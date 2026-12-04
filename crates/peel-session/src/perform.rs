//! Performance mode: launching clips live.
//!
//! The Playlist's lanes are launch lanes and each lane's distinct clips are
//! its slots; slot N of every lane makes scene N. A launch starts on the
//! next bar and replaces whatever the lane was playing; a stop ends on the
//! next bar. Nothing here is a separate sequencer: the session compiles an
//! arrangement made of the launched clips and plays it with the ordinary
//! engine, extending it as the performance runs. Captured performances
//! become a new arrangement holding the launches as they were heard.

use std::collections::HashMap;
use std::sync::Arc;

use peel_document::{
    Arrangement, Clip, ClipContent, Follow, FollowAction, Id, LaunchMode, PadNote, PadTarget,
    Project, SlotLaunch, Time,
};

use crate::{PlayMode, Session};

/// Beats compiled ahead of the playhead; extended as it approaches.
const AHEAD: i64 = 256;

#[derive(Clone, Debug)]
struct Launch {
    template: Clip,
    start: Time,
    stop: Option<Time>,
    /// Its follow action (or one-shot end) has been played forward, or a
    /// stop ended it: nothing more follows from it.
    followed: bool,
    /// Queued by a follow action rather than by hand.
    chained: bool,
    /// Its stop came from its own launch settings (a follow action or a
    /// one-shot end), not from a stop or a replacing launch.
    auto_stop: bool,
}

#[derive(Default)]
pub(crate) struct Performance {
    /// Per lane: what is playing or queued, oldest first (a clip being
    /// replaced stays until its stop).
    lanes: HashMap<Id, Vec<Launch>>,
    /// Launches heard while capturing, with their ends once known.
    log: Vec<(Id, Launch)>,
    capturing: bool,
    horizon: Time,
    /// Seeds Random and Other follow actions, fresh for each performance.
    salt: u64,
    /// The arrangement and launch settings the queued launches were
    /// planned with.
    planned_with: (Id, Vec<SlotLaunch>),
    /// Per lane: stops made by hand (a stop button, a gate release), kept
    /// so replanning a lane's chain does not undo them.
    stops: HashMap<Id, Vec<Time>>,
}

/// What a follow chain needs to know about the project.
struct Chainer {
    bar: Time,
    arr: Arc<peel_document::Arrangement>,
    slots: HashMap<Id, Vec<Clip>>,
    lengths: HashMap<Id, Time>,
    salt: u64,
    /// When replanning: follow actions land no earlier than the bar after
    /// this, so a shortened follow does not reach into the past.
    not_before: Option<Time>,
}

impl Chainer {
    /// Plays `last`'s follow action (or one-shot end) forward, unless it
    /// falls at or after `limit`. Returns the launch it queues, if any.
    fn step(&self, lane: Id, last: &mut Launch, limit: Time) -> Option<Launch> {
        if last.followed {
            return None;
        }
        let src = last.template.content.source_id()?;
        let opts = self.arr.launch_for(lane, src);
        let len = self
            .lengths
            .get(&last.template.id)
            .copied()
            .unwrap_or(last.template.length);
        let once = (opts.mode == LaunchMode::OneShot).then(|| last.start + len);
        let Some(f) = opts.follow else {
            if last.stop.is_none() && once.is_some() {
                last.stop = once;
                last.auto_stop = true;
            }
            last.followed = true;
            return None;
        };
        let mut at = last.start + times(self.bar, f.after_bars.max(1));
        if let Some(t) = self.not_before
            && at <= t
        {
            at = t.floor_to(self.bar) + self.bar;
        }
        if at >= limit {
            // Picked up again when the limit moves on.
            if last.stop.is_none() && once.is_some() {
                last.stop = once;
                last.auto_stop = true;
            }
            return None;
        }
        if last.stop.is_none_or(|s| last.auto_stop || s > at) {
            last.stop = Some(once.map_or(at, |o| o.min(at)));
            last.auto_stop = true;
        }
        last.followed = true;
        let lane_slots = self.slots.get(&lane).map(Vec::as_slice).unwrap_or(&[]);
        let here = lane_slots.iter().position(|c| c.id == last.template.id);
        let n = lane_slots.len();
        let pick = match (f.action, here) {
            (_, _) if n == 0 => None,
            (FollowAction::Stop, _) => None,
            (FollowAction::First, _) => Some(0),
            (FollowAction::Next, Some(i)) => Some((i + 1) % n),
            (FollowAction::Previous, Some(i)) => Some((i + n - 1) % n),
            (FollowAction::Random, _) => Some(roll(self.salt, lane, at, n)),
            (FollowAction::Other, Some(i)) if n > 1 => {
                Some((i + 1 + roll(self.salt, lane, at, n - 1)) % n)
            }
            (_, here) => here,
        }?;
        Some(Launch {
            template: lane_slots[pick].clone(),
            start: at,
            stop: None,
            followed: false,
            chained: true,
            auto_stop: false,
        })
    }

    /// Chains the last launch of `list` forward until `limit`.
    fn run(&self, lane: Id, list: &mut Vec<Launch>, limit: Time) {
        for _ in 0..512 {
            let Some(last) = list.last_mut() else {
                return;
            };
            match self.step(lane, last, limit) {
                Some(next) => list.push(next),
                None => return,
            }
        }
    }
}

/// Ends `l` at `at` as a hand-made stop would, unless it already ends
/// sooner; nothing follows from it.
fn cap(l: &mut Launch, at: Time) {
    if l.stop.is_none_or(|s| s > at) {
        l.stop = Some(at);
        l.auto_stop = false;
    }
    l.followed = true;
}

/// Lets a launch be planned again from its settings, unless a stop made
/// by hand ends it.
fn reopen(l: &mut Launch) {
    if l.stop.is_none() || l.auto_stop {
        l.stop = None;
        l.followed = false;
        l.auto_stop = false;
    }
}

/// A launchable clip in the performance grid.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub clip: Id,
    pub name: String,
    pub color: peel_document::Color,
    pub mode: LaunchMode,
    pub follow: Option<Follow>,
}

/// What a slot is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotState {
    Idle,
    /// Starts on the next bar.
    Queued,
    Playing,
    /// Stops on the next bar.
    Stopping,
}

fn source_key(c: &Clip) -> Option<String> {
    match &c.content {
        ClipContent::Pattern { pattern } => Some(format!("p{pattern}")),
        ClipContent::Audio { asset, .. } => Some(format!("a{asset}")),
        ClipContent::Automation { .. } => None,
    }
}

/// Distinct clips per lane, in the order they first appear.
pub(crate) fn lane_slots(p: &Project) -> Vec<(Id, Vec<Clip>)> {
    let arr = p.arrangement();
    arr.tracks
        .iter()
        .map(|t| {
            let mut clips: Vec<&Clip> = arr.clips.iter().filter(|c| c.track == t.id).collect();
            clips.sort_by_key(|c| c.start);
            let mut seen = Vec::new();
            let mut out = Vec::new();
            for c in clips {
                if let Some(k) = source_key(c)
                    && !seen.contains(&k)
                {
                    seen.push(k);
                    out.push(c.clone());
                }
            }
            (t.id, out)
        })
        .collect()
}

/// `t` repeated `n` times.
fn times(t: Time, n: u32) -> Time {
    (0..n).fold(Time::ZERO, |acc, _| acc + t)
}

/// A pick in `0..n` for a random follow action on `lane` at `at`: the
/// same within one performance, different in the next.
fn roll(salt: u64, lane: Id, at: Time, n: usize) -> usize {
    let mut x = salt
        ^ lane.as_u128() as u64
        ^ ((at.as_f64() * 960.0) as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    (x % n.max(1) as u64) as usize
}

/// A stable id for one occurrence of a launched clip.
fn occurrence(template: Id, start: Time, n: u64) -> Id {
    let s = (start.as_f64() * 960.0).round() as u128;
    Id::from_u128(
        template.as_u128() ^ s.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (u128::from(n) << 64) ^ 0x5eed,
    )
}

/// The clips a launch plays between `start` and `end`: one long clip for a
/// pattern (which loops inside it), repeats for audio.
fn occurrences(l: &Launch, end: Time) -> Vec<Clip> {
    if end <= l.start {
        return Vec::new();
    }
    match &l.template.content {
        ClipContent::Pattern { .. } => vec![Clip {
            id: occurrence(l.template.id, l.start, 0),
            start: l.start,
            length: end - l.start,
            offset: Time::ZERO,
            muted: false,
            ..l.template.clone()
        }],
        _ => {
            let len = l.template.length.max(Time::new(1, 4));
            let mut v = Vec::new();
            let mut at = l.start;
            let mut n = 0;
            while at < end && n < 512 {
                v.push(Clip {
                    id: occurrence(l.template.id, l.start, n),
                    start: at,
                    length: len.min(end - at),
                    muted: false,
                    ..l.template.clone()
                });
                at += len;
                n += 1;
            }
            v
        }
    }
}

impl Performance {
    /// The project as it plays now: the arrangement holds the launches.
    fn project(&self, base: &Project) -> Project {
        let mut p = base.clone();
        let horizon = self.horizon;
        let arr = p.arrangement_mut();
        arr.clips = self
            .lanes
            .values()
            .flatten()
            .flat_map(|l| occurrences(l, l.stop.unwrap_or(horizon).min(horizon)))
            .collect();
        arr.loop_range = None;
        p
    }
}

impl Session {
    /// True while clips are being launched (the Playlist is not playing).
    pub fn performing(&self) -> bool {
        self.perform.is_some()
    }

    /// The launch grid: each lane with its slots.
    pub fn performance_slots(&self) -> Vec<(Id, Vec<Slot>)> {
        let p = self.project();
        lane_slots(p)
            .into_iter()
            .map(|(lane, clips)| {
                let slots = clips
                    .iter()
                    .map(|c| {
                        let (name, color) = match &c.content {
                            ClipContent::Pattern { pattern } => p
                                .pattern(*pattern)
                                .map_or(("Pattern".into(), peel_document::PALETTE[0]), |x| {
                                    (x.name.clone(), x.color)
                                }),
                            ClipContent::Audio { asset, .. } => (
                                p.asset(*asset).map_or("Audio".into(), |a| a.name.clone()),
                                peel_document::PALETTE[7],
                            ),
                            ClipContent::Automation { .. } => {
                                ("Automation".into(), peel_document::PALETTE[3])
                            }
                        };
                        let launch = c
                            .content
                            .source_id()
                            .map(|src| p.arrangement().launch_for(lane, src));
                        Slot {
                            clip: c.id,
                            name,
                            color,
                            mode: launch.map_or(LaunchMode::Trigger, |l| l.mode),
                            follow: launch.and_then(|l| l.follow),
                        }
                    })
                    .collect();
                (lane, slots)
            })
            .collect()
    }

    pub fn slot_state(&self, lane: Id, clip: Id) -> SlotState {
        let Some(perf) = &self.perform else {
            return SlotState::Idle;
        };
        let now = Time::from_f64(self.position().max(0.0), 960);
        let Some(list) = perf.lanes.get(&lane) else {
            return SlotState::Idle;
        };
        // Follow actions queue launches far ahead; only the next bar's
        // changes show as queued or stopping.
        let bar = self.project().time_signature.bar_length();
        let soon = now + bar;
        let mut state = SlotState::Idle;
        for l in list.iter().filter(|l| l.template.id == clip) {
            if l.start > now {
                if l.start <= soon && state == SlotState::Idle {
                    state = SlotState::Queued;
                }
                continue;
            }
            match l.stop {
                Some(s) if s <= now => {}
                Some(s)
                    if s <= soon && !list.iter().any(|x| x.start == s && x.template.id == clip) =>
                {
                    return SlotState::Stopping;
                }
                _ => return SlotState::Playing,
            }
        }
        state
    }

    /// The next bar line after the playhead (or 0 when stopped).
    fn next_bar(&self) -> Time {
        if !self.is_playing() {
            return Time::ZERO;
        }
        let bar = self.project().time_signature.bar_length();
        Time::from_f64(self.position().max(0.0), 960).floor_to(bar) + bar
    }

    fn begin_performance(&mut self) {
        if self.perform.is_none() {
            // Launches play from the top of a fresh, free-running timeline.
            self.stop();
            self.perform = Some(Performance {
                salt: Id::new().as_u128() as u64,
                planned_with: (
                    self.project().active_arrangement,
                    self.project().arrangement().launch.clone(),
                ),
                ..Performance::default()
            });
            self.set_mode(PlayMode::Song);
        }
    }

    /// Launches a slot on the next bar, replacing what its lane plays.
    pub fn launch(&mut self, lane: Id, clip: Id) {
        self.begin_performance();
        let at = self.next_bar();
        self.launch_at(lane, clip, at);
    }

    fn launch_at(&mut self, lane: Id, clip: Id, at: Time) {
        let Some(template) = self
            .project()
            .arrangement()
            .clips
            .iter()
            .find(|c| c.id == clip)
            .cloned()
        else {
            return;
        };
        self.begin_performance();
        let perf = self.perform.as_mut().expect("performing");
        // Queued launches that never get to play are not part of a capture,
        // and a launch replaces the stops queued after it.
        perf.log.retain(|(k, l)| !(*k == lane && l.start >= at));
        perf.stops.entry(lane).or_default().retain(|t| *t < at);
        let list = perf.lanes.entry(lane).or_default();
        // Anything still queued for this lane is replaced; what plays stops
        // where the new clip starts.
        list.retain(|l| l.start < at);
        for l in list.iter_mut() {
            if l.stop.is_none_or(|s| s > at) {
                l.stop = Some(at);
                l.followed = true;
                l.auto_stop = false;
            }
        }
        list.push(Launch {
            template,
            start: at,
            stop: None,
            followed: false,
            chained: false,
            auto_stop: false,
        });
        self.performance_changed(at);
    }

    /// Changes how a slot launches, as one undo step.
    pub fn set_slot_launch(
        &mut self,
        lane: Id,
        clip: Id,
        mode: LaunchMode,
        follow: Option<Follow>,
    ) {
        let Some(source) = self
            .project()
            .arrangement()
            .clips
            .iter()
            .find(|c| c.id == clip)
            .and_then(|c| c.content.source_id())
        else {
            return;
        };
        self.doc.edit("Change launch settings", |p| {
            p.arrangement_mut().set_launch(SlotLaunch {
                lane,
                source,
                mode,
                follow,
            });
        });
        self.replan_changed_lanes();
    }

    /// Replans the lanes whose launch settings differ from the ones their
    /// queued launches were planned with, however they changed (a menu, an
    /// undo, a script).
    pub(crate) fn replan_changed_lanes(&mut self) {
        let Some(perf) = self.perform.as_ref() else {
            return;
        };
        let arr_id = self.project().active_arrangement;
        let now = &self.project().arrangement().launch;
        if (arr_id, now) == (perf.planned_with.0, &perf.planned_with.1) {
            return;
        }
        // Another arrangement (a capture just landed, say) is not a change
        // of these lanes' settings.
        let same_arrangement = arr_id == perf.planned_with.0;
        let mut lanes: Vec<Id> = now
            .iter()
            .filter(|l| !perf.planned_with.1.contains(l))
            .chain(perf.planned_with.1.iter().filter(|l| !now.contains(l)))
            .map(|l| l.lane)
            .collect();
        lanes.sort();
        lanes.dedup();
        let now = now.clone();
        if let Some(perf) = self.perform.as_mut() {
            perf.planned_with = (arr_id, now);
        }
        if same_arrangement {
            for lane in lanes {
                self.rechain_lane(lane);
            }
        }
    }

    /// Plays a lane's follow actions forward again from what is sounding
    /// now, after its launch settings change. Launches queued by hand and
    /// stops made by hand stay.
    fn rechain_lane(&mut self, lane: Id) {
        let now = Time::from_f64(self.position().max(0.0), 960);
        let Some(mut chainer) = self.chainer() else {
            return;
        };
        chainer.not_before = Some(now);
        let Some(perf) = self.perform.as_mut() else {
            return;
        };
        let horizon = perf.horizon;
        let Some(list) = perf.lanes.get_mut(&lane) else {
            return;
        };
        // What has started stays; of what is queued, only launches made by
        // hand stay. Stops made by hand are kept as events.
        let old = std::mem::take(list);
        let dropped: Vec<(Time, Id)> = old
            .iter()
            .filter(|l| l.chained && l.start > now)
            .map(|l| (l.start, l.template.id))
            .collect();
        let (mut out, rest): (Vec<Launch>, Vec<Launch>) =
            old.into_iter().partition(|l| l.start <= now);
        enum Event {
            Launch(Box<Launch>),
            Stop,
        }
        let stops = perf.stops.entry(lane).or_default();
        stops.retain(|t| *t > now);
        let mut events: Vec<(Time, Event)> = rest
            .into_iter()
            .filter(|l| !l.chained)
            .map(|l| (l.start, Event::Launch(Box::new(l))))
            .chain(stops.iter().map(|t| (*t, Event::Stop)))
            .collect();
        events.sort_by_key(|(t, _)| *t);
        // Play the chain forward between the events, each capping what
        // came before it.
        if let Some(last) = out.last_mut() {
            reopen(last);
        }
        for (at, event) in events {
            chainer.run(lane, &mut out, at);
            if let Some(last) = out.last_mut() {
                cap(last, at);
            }
            if let Event::Launch(mut l) = event {
                reopen(&mut l);
                out.push(*l);
            }
        }
        chainer.run(lane, &mut out, horizon);
        *list = out;
        perf.log
            .retain(|(k, l)| !(*k == lane && dropped.contains(&(l.start, l.template.id))));
        // A settings change never starts the transport.
        self.replan_performance(now);
    }

    /// Waits for the next controller note and maps it to `target`. The
    /// note does not play while learning.
    pub fn learn_pad(&mut self, target: PadTarget) {
        self.pad_learn = Some((target, self.project().active_arrangement));
        self.io.bridge.pads.set_learning(true);
    }

    pub fn cancel_pad_learn(&mut self) {
        self.pad_learn = None;
        self.io.bridge.pads.set_learning(false);
    }

    /// The target waiting for a note, while learning.
    pub fn pad_learning(&self) -> Option<PadTarget> {
        self.pad_learn.map(|(t, _)| t)
    }

    /// The pad target of a slot, for [`learn_pad`](Self::learn_pad).
    pub fn slot_pad_target(&self, lane: Id, clip: Id) -> Option<PadTarget> {
        let source = self
            .project()
            .arrangement()
            .clips
            .iter()
            .find(|c| c.id == clip)?
            .content
            .source_id()?;
        Some(PadTarget::Slot { lane, source })
    }

    /// Forgets the note of `target`.
    pub fn clear_pad(&mut self, target: PadTarget) {
        if self.project().arrangement().pad_for(target).is_some() {
            self.doc.edit("Clear pad", |p| {
                p.arrangement_mut().set_pad(target, None);
            });
        }
    }

    /// Learns notes, keeps the MIDI thread's pad notes current and plays
    /// what pads were pressed. Called every frame.
    pub(crate) fn poll_pads(&mut self) {
        // Learning belongs to the arrangement it started in.
        if self
            .pad_learn
            .is_some_and(|(_, a)| a != self.project().active_arrangement)
        {
            self.cancel_pad_learn();
        }
        if let Some((channel, key)) = self.io.bridge.pads.take_learned()
            && let Some((target, _)) = self.pad_learn.take()
        {
            let note = PadNote { channel, key };
            self.doc.edit("Learn pad", |p| {
                p.arrangement_mut().set_pad(target, Some(note));
            });
        }
        let key = (self.doc.revision(), self.project().active_arrangement);
        if self.pads_synced != Some(key) {
            self.pads_synced = Some(key);
            // Only pads whose slot or scene exists take their note; the
            // rest play instruments again until the slot comes back (an
            // undo, say).
            let slots = lane_slots(self.project());
            let rows = slots.iter().map(|(_, c)| c.len()).max().unwrap_or(0);
            let notes: Vec<(u8, u8)> = self
                .project()
                .arrangement()
                .pads
                .iter()
                .filter(|p| match p.target {
                    PadTarget::Scene { index } => (index as usize) < rows,
                    PadTarget::Slot { lane, source } => slots.iter().any(|(l, c)| {
                        *l == lane && c.iter().any(|c| c.content.source_id() == Some(source))
                    }),
                })
                .map(|p| (p.note.channel, p.note.key))
                .collect();
            self.io.bridge.pads.set_mapped(notes.into_iter());
        }
        for (channel, key, on) in self.io.bridge.pads.drain() {
            self.press_pad(PadNote { channel, key }, on);
        }
    }

    /// What a pad press or release does: launch (or, for a gate, hold) its
    /// slot, or launch its scene.
    pub fn press_pad(&mut self, note: PadNote, on: bool) {
        let pads: Vec<PadTarget> = self
            .project()
            .arrangement()
            .pads
            .iter()
            .filter(|p| p.note == note)
            .map(|p| p.target)
            .collect();
        for target in pads {
            match target {
                PadTarget::Scene { index } => {
                    if on {
                        self.launch_scene(index as usize);
                    }
                }
                PadTarget::Slot { lane, source } => {
                    let Some(clip) = lane_slots(self.project())
                        .into_iter()
                        .find(|(l, _)| *l == lane)
                        .and_then(|(_, clips)| {
                            clips
                                .into_iter()
                                .find(|c| c.content.source_id() == Some(source))
                        })
                    else {
                        continue;
                    };
                    let gate = self.project().arrangement().launch_for(lane, source).mode
                        == LaunchMode::Gate;
                    match (on, gate) {
                        (true, _) => self.launch(lane, clip.id),
                        (false, true) => self.release_gate(lane, clip.id),
                        (false, false) => {}
                    }
                }
            }
        }
    }

    /// Releases a gate slot: it stops on the next beat, after sounding for
    /// at least a beat.
    pub fn release_gate(&mut self, lane: Id, clip: Id) {
        let Some(perf) = self.perform.as_ref() else {
            return;
        };
        let beat = Time::new(1, 1);
        let now = Time::from_f64(self.position().max(0.0), 960);
        let next_beat = now.floor_to(beat) + beat;
        let Some(start) = perf
            .lanes
            .get(&lane)
            .and_then(|v| {
                v.iter()
                    .find(|l| l.template.id == clip && l.stop.is_none_or(|s| s > now))
            })
            .map(|l| l.start)
        else {
            return;
        };
        self.stop_lane_at(lane, next_beat.max(start + beat));
    }

    /// Plays follow actions and one-shot ends forward to the horizon: each
    /// lane's last launch that has no stop yet gets one, and a follow
    /// action queues the slot it picks.
    fn chain_follows(&mut self) {
        let Some(chainer) = self.chainer() else {
            return;
        };
        let Some(perf) = self.perform.as_mut() else {
            return;
        };
        let horizon = perf.horizon;
        for (lane, list) in perf.lanes.iter_mut() {
            chainer.run(*lane, list, horizon);
        }
    }

    fn chainer(&self) -> Option<Chainer> {
        let perf = self.perform.as_ref()?;
        let p = self.doc.project();
        let arr = p.arrangement().clone();
        let lengths = arr
            .clips
            .iter()
            .map(|c| {
                let len = match &c.content {
                    ClipContent::Pattern { pattern } => {
                        p.pattern(*pattern).map_or(c.length, |pt| pt.length)
                    }
                    _ => c.length,
                };
                (c.id, len.max(Time::new(1, 4)))
            })
            .collect();
        Some(Chainer {
            bar: p.time_signature.bar_length(),
            slots: lane_slots(p).into_iter().collect(),
            lengths,
            arr,
            salt: perf.salt,
            not_before: None,
        })
    }

    /// Stops a lane on the next bar.
    pub fn stop_lane(&mut self, lane: Id) {
        let at = self.next_bar();
        self.stop_lane_at(lane, at);
    }

    fn stop_lane_at(&mut self, lane: Id, at: Time) {
        let Some(perf) = self.perform.as_mut() else {
            return;
        };
        perf.log.retain(|(k, l)| !(*k == lane && l.start >= at));
        let stops = perf.stops.entry(lane).or_default();
        stops.retain(|t| *t < at);
        stops.push(at);
        if let Some(list) = perf.lanes.get_mut(&lane) {
            list.retain(|l| l.start < at);
            for l in list.iter_mut() {
                if l.stop.is_none_or(|s| s > at) {
                    l.stop = Some(at);
                    l.followed = true;
                    l.auto_stop = false;
                }
            }
        }
        self.performance_changed(at);
    }

    /// Launches slot `index` of every lane on the same bar; lanes without
    /// one stop there.
    pub fn launch_scene(&mut self, index: usize) {
        self.begin_performance();
        let at = self.next_bar();
        for (lane, slots) in lane_slots(self.project()) {
            match slots.get(index) {
                Some(c) => self.launch_at(lane, c.id, at),
                None => self.stop_lane_at(lane, at),
            }
        }
    }

    /// Stops every lane and leaves performance mode (keeping a capture).
    pub fn stop_performance(&mut self) {
        if self.perform.is_none() {
            return;
        }
        if self.performance_capturing() {
            self.set_performance_capture(false);
        }
        self.perform = None;
        self.stop();
        self.synced = None;
    }

    pub fn performance_capturing(&self) -> bool {
        self.perform.as_ref().is_some_and(|p| p.capturing)
    }

    /// Starts or ends capture. Ending it writes what was heard into a new
    /// arrangement and makes it active.
    pub fn set_performance_capture(&mut self, on: bool) {
        if on {
            self.begin_performance();
            if let Some(p) = self.perform.as_mut() {
                p.capturing = true;
                p.log.clear();
                // What is already playing is part of the take.
                let lanes: Vec<(Id, Launch)> = p
                    .lanes
                    .iter()
                    .flat_map(|(k, v)| v.iter().map(|l| (*k, l.clone())))
                    .collect();
                p.log = lanes;
            }
            return;
        }
        let end = self.next_bar();
        let Some(p) = self.perform.as_mut() else {
            return;
        };
        if !p.capturing {
            return;
        }
        p.capturing = false;
        let mut taken: Vec<(Id, Launch)> = std::mem::take(&mut p.log);
        // Close what is still playing at the next bar, and take the latest
        // stops of logged launches from the live state.
        for (lane, l) in &mut taken {
            if let Some(live) = p.lanes.get(lane).and_then(|v| {
                v.iter()
                    .find(|x| x.start == l.start && x.template.id == l.template.id)
            }) {
                l.stop = live.stop;
            }
            l.stop = Some(l.stop.unwrap_or(end).min(end));
        }
        taken.retain(|(_, l)| l.stop.is_some_and(|s| s > l.start));
        if taken.is_empty() {
            return;
        }
        // Start the take at its first launch.
        let first = taken
            .iter()
            .map(|(_, l)| l.start)
            .min()
            .unwrap_or(Time::ZERO);
        let base = self.project().arrangement().as_ref().clone();
        let n = self.project().arrangements.len() + 1;
        // The take gets lanes of its own, mirroring the source lanes.
        let lanes: HashMap<Id, Id> = base.tracks.iter().map(|t| (t.id, Id::new())).collect();
        let tracks = base
            .tracks
            .iter()
            .map(|t| peel_document::Track {
                id: lanes[&t.id],
                ..t.clone()
            })
            .collect();
        let clips: Vec<Clip> = taken
            .iter()
            .flat_map(|(_, l)| {
                let shifted = Launch {
                    start: l.start - first,
                    stop: l.stop.map(|s| s - first),
                    template: l.template.clone(),
                    followed: true,
                    chained: l.chained,
                    auto_stop: false,
                };
                occurrences(&shifted, shifted.stop.unwrap_or(shifted.start))
            })
            .map(|c| Clip {
                id: Id::new(),
                track: lanes.get(&c.track).copied().unwrap_or(c.track),
                ..c
            })
            .collect();
        let arr = Arrangement {
            id: Id::new(),
            name: format!("Performance {n}"),
            tracks,
            clips,
            markers: Vec::new(),
            loop_range: None,
            launch: Vec::new(),
            pads: Vec::new(),
        };
        let aid = arr.id;
        self.doc.edit("Capture performance", |p| {
            p.arrangements.push(Arc::new(arr));
            p.active_arrangement = aid;
        });
    }

    fn performance_changed(&mut self, at: Time) {
        self.replan_performance(at);
        if !self.is_playing() {
            self.seek(0.0);
            self.play();
        }
    }

    /// Plays follow actions forward from `at` and logs new launches,
    /// without touching the transport.
    fn replan_performance(&mut self, at: Time) {
        let ahead = Time::beats(AHEAD);
        if let Some(p) = self.perform.as_mut() {
            p.horizon = p.horizon.max(at + ahead);
        }
        self.chain_follows();
        if let Some(p) = self.perform.as_mut()
            && p.capturing
        {
            for (lane, list) in &p.lanes {
                for l in list {
                    if !p.log.iter().any(|(k, x)| {
                        k == lane && x.start == l.start && x.template.id == l.template.id
                    }) {
                        p.log.push((*lane, l.clone()));
                    }
                }
            }
        }
        self.synced = None;
    }

    /// The project the plan is compiled from while performing.
    pub(crate) fn performance_project(&self) -> Option<Project> {
        self.perform.as_ref().map(|p| p.project(self.doc.project()))
    }

    /// Keeps the compiled performance ahead of the playhead.
    pub(crate) fn extend_performance(&mut self) {
        if !self.is_playing() {
            return;
        }
        let now = Time::from_f64(self.position().max(0.0), 960);
        let Some(p) = self.perform.as_mut() else {
            return;
        };
        if now + Time::beats(AHEAD / 2) > p.horizon {
            p.horizon = now + Time::beats(AHEAD);
            let at = p.horizon - Time::beats(AHEAD);
            // Follow actions run on into the new stretch.
            self.performance_changed(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template;

    fn clips_on(p: &Project, lane: Id) -> Vec<Clip> {
        let mut v: Vec<Clip> = p
            .arrangement()
            .clips
            .iter()
            .filter(|c| c.track == lane)
            .cloned()
            .collect();
        v.sort_by_key(|c| c.start);
        v
    }

    #[test]
    fn lanes_offer_their_distinct_clips_as_slots() {
        let s = Session::new_silent(template::beat_and_melody());
        let slots = s.performance_slots();
        assert_eq!(slots[0].1.len(), 1, "the Beat lane has one pattern");
        assert_eq!(slots[0].1[0].name, "Beat");
        assert!(
            slots.iter().skip(3).all(|(_, s)| s.is_empty()),
            "empty lanes have no slots"
        );
    }

    #[test]
    fn launching_plays_from_the_top_and_switches_on_the_bar() {
        let mut s = Session::new_silent(template::beat_and_melody());
        let slots = s.performance_slots();
        let (drums, beat) = (slots[0].0, slots[0].1[0].clip);
        let (chords_lane, chords) = (slots[1].0, slots[1].1[0].clip);
        s.launch(drums, beat);
        assert!(s.performing() && s.is_playing());
        let p = s.performance_project().unwrap();
        let d = clips_on(&p, drums);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].start, Time::ZERO);
        assert!(d[0].length >= Time::beats(AHEAD), "plays on");
        // A launch while playing waits for the next bar.
        s.launch(chords_lane, chords);
        let p = s.performance_project().unwrap();
        let c = clips_on(&p, chords_lane);
        let bar = Time::beats(4);
        assert!(
            c[0].start > Time::ZERO && c[0].start.rem_euclid(bar) == Time::ZERO,
            "{:?}",
            c[0].start
        );
        // Stopping the drums ends them on a bar.
        s.stop_lane(drums);
        let p = s.performance_project().unwrap();
        let d = clips_on(&p, drums);
        assert!(d[0].end().rem_euclid(bar) == Time::ZERO);
        assert!(d[0].end() <= c[0].start + bar);
        s.stop_performance();
        assert!(!s.performing());
    }

    /// A project whose first lane offers two slots, A and B, each one bar.
    fn two_slots() -> (Session, Id, Id, Id) {
        let mut p = template::beat_and_melody();
        let lane = p.arrangement().tracks[0].id;
        let first = p
            .arrangement()
            .clips
            .iter()
            .find(|c| c.track == lane)
            .unwrap()
            .clone();
        let ClipContent::Pattern { pattern } = first.content else {
            panic!("pattern clip");
        };
        let mut b = (**p.pattern(pattern).unwrap()).clone();
        b.id = Id::new();
        b.name = "B".into();
        b.expression.clear();
        for n in &mut b.notes {
            n.id = Id::new();
        }
        let bid = b.id;
        p.patterns.push(Arc::new(b));
        let arr = p.arrangement_mut();
        arr.clips.retain(|c| c.track != lane);
        let a_clip = Clip {
            id: Id::new(),
            start: Time::ZERO,
            ..first.clone()
        };
        let b_clip = Clip {
            id: Id::new(),
            start: Time::beats(16),
            content: ClipContent::Pattern { pattern: bid },
            ..first
        };
        let (a, b) = (a_clip.id, b_clip.id);
        arr.clips.push(a_clip);
        arr.clips.push(b_clip);
        (Session::new_silent(p), lane, a, b)
    }

    fn launches(s: &Session, lane: Id) -> Vec<(Id, Time, Option<Time>)> {
        s.perform.as_ref().unwrap().lanes[&lane]
            .iter()
            .map(|l| (l.template.id, l.start, l.stop))
            .collect()
    }

    #[test]
    fn a_follow_action_alternates_slots_on_its_bars() {
        let (mut s, lane, a, b) = two_slots();
        let follow = Some(Follow {
            after_bars: 2,
            action: FollowAction::Next,
        });
        s.set_slot_launch(lane, a, LaunchMode::Trigger, follow);
        s.set_slot_launch(lane, b, LaunchMode::Trigger, follow);
        assert_eq!(s.doc.undo_label(), Some("Change launch settings"));
        assert_eq!(s.performance_slots()[0].1[0].follow, follow);
        s.launch(lane, a);
        let l = launches(&s, lane);
        assert!(l.len() > 10, "chained to the horizon");
        for (k, (clip, start, stop)) in l.iter().take(6).enumerate() {
            let at = Time::beats(8 * k as i64);
            assert_eq!(*clip, if k % 2 == 0 { a } else { b });
            assert_eq!(*start, at);
            assert_eq!(*stop, Some(at + Time::beats(8)));
        }
        // Launching by hand drops the queued chain from that bar on.
        s.launch(lane, b);
        let l = launches(&s, lane);
        assert!(
            l.iter()
                .all(|x| x.1 <= Time::beats(4) || x.0 == b || x.0 == a)
        );
    }

    #[test]
    fn changing_a_follow_while_playing_replans_the_chain() {
        let (mut s, lane, a, b) = two_slots();
        let next = Some(Follow {
            after_bars: 2,
            action: FollowAction::Next,
        });
        s.set_slot_launch(lane, a, LaunchMode::Trigger, next);
        s.set_slot_launch(lane, b, LaunchMode::Trigger, next);
        s.launch(lane, a);
        assert!(launches(&s, lane).len() > 10);
        // A no longer follows: it plays on, and the queued chain goes.
        s.set_slot_launch(lane, a, LaunchMode::Trigger, None);
        assert_eq!(launches(&s, lane), vec![(a, Time::beats(0), None)]);
        // While stopped, a settings change replans without playing.
        s.stop();
        s.set_slot_launch(lane, a, LaunchMode::Trigger, None);
        assert!(!s.is_playing(), "a menu change does not start playback");
        // Following again picks the chain back up from A.
        let stop = Some(Follow {
            after_bars: 1,
            action: FollowAction::Stop,
        });
        s.set_slot_launch(lane, a, LaunchMode::Trigger, stop);
        assert_eq!(
            launches(&s, lane),
            vec![(a, Time::beats(0), Some(Time::beats(4)))]
        );
        // Undoing a change replans too, on the next tick.
        s.set_slot_launch(lane, a, LaunchMode::Trigger, next);
        assert!(launches(&s, lane).len() > 1, "following again");
        s.doc.undo();
        s.tick();
        assert_eq!(
            launches(&s, lane),
            vec![(a, Time::beats(0), Some(Time::beats(4)))],
            "back to Stop after a bar"
        );
        // A stop made by hand stays when settings change.
        s.set_slot_launch(lane, a, LaunchMode::Trigger, None);
        s.stop_lane_at(lane, Time::beats(12));
        s.set_slot_launch(lane, a, LaunchMode::Trigger, next);
        assert_eq!(
            launches(&s, lane),
            vec![(a, Time::beats(0), Some(Time::beats(12)))]
        );
        let _ = b;
    }

    #[test]
    fn a_pad_whose_slot_is_gone_plays_its_note_again() {
        let (mut s, lane, _, b) = two_slots();
        let target = s.slot_pad_target(lane, b).unwrap();
        let note = PadNote {
            channel: 9,
            key: 40,
        };
        s.doc
            .edit("Pad", |p| p.arrangement_mut().set_pad(target, Some(note)));
        s.poll_midi();
        assert!(
            s.io.bridge.pads.take(9, 40, true),
            "mapped while the slot exists"
        );
        s.io.bridge.pads.drain();
        s.doc.edit("Delete", |p| {
            p.arrangement_mut().clips.retain(|c| c.id != b)
        });
        s.poll_midi();
        assert!(
            !s.io.bridge.pads.take(9, 40, true),
            "free once the slot is gone"
        );
        s.doc.undo();
        s.poll_midi();
        assert!(s.io.bridge.pads.take(9, 40, true), "back with an undo");
    }

    #[test]
    fn replanning_keeps_stops_and_launches_made_by_hand() {
        let (mut s, lane, a, b) = two_slots();
        let next = Some(Follow {
            after_bars: 1,
            action: FollowAction::Next,
        });
        s.set_slot_launch(lane, a, LaunchMode::Trigger, next);
        s.set_slot_launch(lane, b, LaunchMode::Trigger, next);
        s.launch(lane, a);
        // A stop by hand on a queued follow launch survives a replan.
        s.stop_lane_at(lane, Time::beats(10));
        let stopped = launches(&s, lane);
        assert_eq!(stopped.last().unwrap().2, Some(Time::beats(10)));
        s.rechain_lane(lane);
        assert_eq!(launches(&s, lane), stopped, "unchanged by a replan");

        // A chained launch before one queued by hand is planned again.
        let (mut s, lane, a, b) = two_slots();
        s.set_slot_launch(lane, a, LaunchMode::Trigger, next);
        s.launch(lane, a);
        s.launch_at(lane, a, Time::beats(8));
        let before = launches(&s, lane);
        assert_eq!(
            before[1],
            (b, Time::beats(4), Some(Time::beats(8))),
            "{before:?}"
        );
        s.rechain_lane(lane);
        let after = launches(&s, lane);
        assert_eq!(
            after[1],
            (b, Time::beats(4), Some(Time::beats(8))),
            "{after:?}"
        );
        assert_eq!(after[2].0, a);
        assert_eq!(after[2].1, Time::beats(8));

        // A one-shot that has already ended still hands on to its follow.
        let (mut s, lane, a, b) = two_slots();
        let later = Some(Follow {
            after_bars: 2,
            action: FollowAction::Next,
        });
        s.set_slot_launch(lane, a, LaunchMode::OneShot, later);
        s.launch(lane, a);
        let first = launches(&s, lane);
        assert_eq!(first[1].0, b);
        assert_eq!(first[1].1, Time::beats(8));
        s.seek(5.0);
        s.rechain_lane(lane);
        let after = launches(&s, lane);
        assert_eq!(after.len(), 2, "{after:?}");
        assert_eq!(after[1], (b, Time::beats(8), None));
    }

    #[test]
    fn a_shortened_follow_lands_on_the_next_bar_not_in_the_past() {
        let (mut s, lane, a, _) = two_slots();
        let long = Some(Follow {
            after_bars: 8,
            action: FollowAction::Next,
        });
        s.set_slot_launch(lane, a, LaunchMode::Trigger, long);
        s.launch(lane, a);
        s.seek(13.0);
        s.set_slot_launch(
            lane,
            a,
            LaunchMode::Trigger,
            Some(Follow {
                after_bars: 1,
                action: FollowAction::Next,
            }),
        );
        let l = launches(&s, lane);
        assert_eq!(l[0], (a, Time::ZERO, Some(Time::beats(16))), "{l:?}");
        assert_eq!(l[1].1, Time::beats(16), "the next bar after now");
        assert!(
            l.iter()
                .all(|x| x.1 == Time::ZERO || x.1 >= Time::beats(16))
        );
    }

    #[test]
    fn a_capture_landing_does_not_end_the_chains_still_playing() {
        let (mut s, lane, a, _) = two_slots();
        let next = Some(Follow {
            after_bars: 1,
            action: FollowAction::Next,
        });
        s.set_slot_launch(lane, a, LaunchMode::Trigger, next);
        s.set_performance_capture(true);
        s.launch(lane, a);
        let before = launches(&s, lane);
        s.set_performance_capture(false);
        s.tick();
        assert_eq!(launches(&s, lane), before);
    }

    #[test]
    fn a_one_shot_plays_its_length_once_and_stop_ends_a_chain() {
        let (mut s, lane, a, b) = two_slots();
        s.set_slot_launch(lane, a, LaunchMode::OneShot, None);
        s.set_slot_launch(
            lane,
            b,
            LaunchMode::Trigger,
            Some(Follow {
                after_bars: 1,
                action: FollowAction::Stop,
            }),
        );
        s.launch(lane, a);
        let len = {
            let p = s.project();
            let ClipContent::Pattern { pattern } = p
                .arrangement()
                .clips
                .iter()
                .find(|c| c.id == a)
                .unwrap()
                .content
            else {
                unreachable!()
            };
            p.pattern(pattern).unwrap().length
        };
        assert_eq!(launches(&s, lane), vec![(a, Time::ZERO, Some(len))]);
        s.launch(lane, b);
        let l = launches(&s, lane);
        let (_, start, stop) = *l.last().unwrap();
        assert_eq!(stop, Some(start + Time::beats(4)));
        // Defaults store nothing.
        s.set_slot_launch(lane, a, LaunchMode::Trigger, None);
        s.set_slot_launch(lane, b, LaunchMode::Trigger, None);
        assert!(s.project().arrangement().launch.is_empty());
    }

    #[test]
    fn a_one_shot_chain_carries_on_past_the_horizon() {
        let (mut s, lane, a, b) = two_slots();
        let next = Some(Follow {
            after_bars: 4,
            action: FollowAction::Next,
        });
        s.set_slot_launch(lane, a, LaunchMode::OneShot, next);
        s.set_slot_launch(lane, b, LaunchMode::OneShot, next);
        s.launch(lane, a);
        let before = launches(&s, lane).last().unwrap().1;
        let horizon = s.perform.as_ref().unwrap().horizon;
        assert!(before < horizon);
        // The playhead moves on: the chain resumes from where it paused.
        s.perform.as_mut().unwrap().horizon = horizon + Time::beats(AHEAD);
        s.chain_follows();
        let l = launches(&s, lane);
        assert!(l.last().unwrap().1 > horizon, "{:?}", l.last());
        for w in l.windows(2) {
            assert_eq!(w[1].1 - w[0].1, Time::beats(16), "one every 4 bars");
            assert_ne!(w[0].0, w[1].0);
        }
    }

    #[test]
    fn random_and_other_pick_slots_of_the_lane() {
        let (mut s, lane, a, b) = two_slots();
        let other = Some(Follow {
            after_bars: 1,
            action: FollowAction::Other,
        });
        s.set_slot_launch(lane, a, LaunchMode::Trigger, other);
        s.set_slot_launch(lane, b, LaunchMode::Trigger, other);
        s.launch(lane, a);
        let l = launches(&s, lane);
        // With two slots, Other always switches.
        for w in l.windows(2) {
            assert_ne!(w[0].0, w[1].0);
        }
        let random = Some(Follow {
            after_bars: 1,
            action: FollowAction::Random,
        });
        s.stop_performance();
        s.set_slot_launch(lane, a, LaunchMode::Trigger, random);
        s.set_slot_launch(lane, b, LaunchMode::Trigger, random);
        s.launch(lane, a);
        let l = launches(&s, lane);
        assert!(l.iter().any(|x| x.0 == a) && l.iter().any(|x| x.0 == b));
        assert!(l.windows(2).any(|w| w[0].0 == w[1].0), "Random may repeat");
    }

    fn note_on(channel: u8, key: u8) -> peel_midi_io::MidiEvent {
        peel_midi_io::MidiEvent::NoteOn {
            channel,
            key,
            velocity: 100,
        }
    }

    #[test]
    fn a_learned_pad_launches_its_slot_and_a_scene_pad_its_scene() {
        let (mut s, lane, a, b) = two_slots();
        let target = s.slot_pad_target(lane, b).unwrap();
        s.learn_pad(target);
        assert_eq!(s.pad_learning(), Some(target));
        // The next note is learned, not played.
        s.handle_midi_event(note_on(9, 36));
        s.poll_midi();
        assert_eq!(s.pad_learning(), None);
        assert_eq!(s.doc.undo_label(), Some("Learn pad"));
        assert_eq!(
            s.project().arrangement().pad_for(target),
            Some(PadNote {
                channel: 9,
                key: 36
            })
        );
        // Pressing it launches the slot.
        s.poll_midi();
        s.handle_midi_event(note_on(9, 36));
        s.poll_midi();
        assert!(s.performing());
        assert_eq!(launches(&s, lane).last().unwrap().0, b);
        // Other notes are left alone.
        assert!(!s.io.bridge.pads.take(9, 37, true));
        // A note learned to a scene moves it to the scene: one note, one job.
        s.learn_pad(PadTarget::Scene { index: 0 });
        s.handle_midi_event(note_on(9, 36));
        s.poll_midi();
        let arr = s.project().arrangement();
        assert_eq!(arr.pads.len(), 1);
        assert_eq!(arr.pad_for(PadTarget::Scene { index: 0 }).unwrap().key, 36);
        s.poll_midi();
        s.handle_midi_event(note_on(9, 36));
        s.poll_midi();
        assert_eq!(launches(&s, lane).last().unwrap().0, a, "scene 0 is slot A");
        s.clear_pad(PadTarget::Scene { index: 0 });
        s.poll_midi();
        assert!(
            !s.io.bridge.pads.take(9, 36, true),
            "a cleared pad plays again"
        );
    }

    #[test]
    fn a_capture_leaves_out_follow_launches_that_were_replaced() {
        let (mut s, lane, a, b) = two_slots();
        let next = Some(Follow {
            after_bars: 1,
            action: FollowAction::Next,
        });
        s.set_slot_launch(lane, a, LaunchMode::Trigger, next);
        s.set_slot_launch(lane, b, LaunchMode::Trigger, next);
        s.set_performance_capture(true);
        s.launch(lane, a);
        // A then B are queued bar after bar; stopping the lane at bar 2
        // drops the rest of the chain.
        let logged = |s: &Session| -> Vec<Time> {
            s.perform
                .as_ref()
                .unwrap()
                .log
                .iter()
                .map(|(_, l)| l.start)
                .collect()
        };
        assert!(
            logged(&s).iter().any(|t| *t > Time::beats(8)),
            "the chain was logged"
        );
        s.stop_lane_at(lane, Time::beats(8));
        let starts = logged(&s);
        assert!(!starts.is_empty());
        assert!(
            starts.iter().all(|t| *t < Time::beats(8)),
            "the dropped chain is out of the capture: {starts:?}"
        );
        // Replacing by hand drops the queued chain from the log too.
        s.launch(lane, a);
        s.launch_at(lane, b, Time::beats(12));
        assert!(logged(&s).iter().filter(|t| **t > Time::beats(12)).count() > 0);
        s.launch_at(lane, a, Time::beats(16));
        let after: Vec<(Id, Time)> = s
            .perform
            .as_ref()
            .unwrap()
            .log
            .iter()
            .filter(|(_, l)| l.start >= Time::beats(16))
            .map(|(_, l)| (l.template.id, l.start))
            .collect();
        assert_eq!(after.first(), Some(&(a, Time::beats(16))), "{after:?}");
        s.set_performance_capture(false);
    }

    #[test]
    fn learning_passes_note_offs_and_ends_with_the_arrangement() {
        let (mut s, lane, _, b) = two_slots();
        let target = s.slot_pad_target(lane, b).unwrap();
        s.learn_pad(target);
        assert!(
            !s.io.bridge.pads.take(0, 60, false),
            "a note-off still plays"
        );
        // Switching arrangements abandons the learn.
        let other = Arc::new(Arrangement {
            id: Id::new(),
            name: "Other".into(),
            tracks: Vec::new(),
            clips: Vec::new(),
            markers: Vec::new(),
            loop_range: None,
            launch: Vec::new(),
            pads: Vec::new(),
        });
        let oid = other.id;
        s.doc.edit("Add", |p| {
            p.arrangements.push(other);
            p.active_arrangement = oid;
        });
        s.poll_midi();
        assert_eq!(s.pad_learning(), None);
        assert!(!s.io.bridge.pads.take(0, 61, true), "no longer learning");
    }

    #[test]
    fn a_captured_performance_becomes_an_arrangement() {
        let mut s = Session::new_silent(template::beat_and_melody());
        let slots = s.performance_slots();
        let arrangements = s.project().arrangements.len();
        s.set_performance_capture(true);
        s.launch_scene(0);
        s.set_performance_capture(false);
        let p = s.project();
        assert_eq!(p.arrangements.len(), arrangements + 1);
        let take = p.arrangement();
        assert!(take.name.starts_with("Performance"));
        // Every lane with a slot was captured, starting at zero.
        let lanes_with_slots = slots.iter().filter(|(_, s)| !s.is_empty()).count();
        for i in 0..lanes_with_slots {
            let on = clips_on(p, take.tracks[i].id);
            assert!(!on.is_empty(), "lane {i} captured");
            assert_eq!(on[0].start, Time::ZERO);
        }
        assert!(peel_document::validate(p).iter().all(|i| !i.is_error()));
        assert_eq!(s.doc.undo_label(), Some("Capture performance"));
    }
}
