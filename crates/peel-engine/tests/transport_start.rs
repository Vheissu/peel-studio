//! Devices hear the transport start, even while idle.
mod common;

use std::sync::atomic::Ordering;

use common::*;
use peel_engine::{EngineCommand, OfflineEngine};
use peel_time::TempoMap;

#[test]
fn play_tells_every_device_including_idle_ones() {
    // No notes: the gate stays silent, so the engine skips processing it.
    let mut off = OfflineEngine::new(SR, &config());
    let gate = Gate::new();
    let starts = gate.starts.clone();
    off.send(EngineCommand::InstallDevice {
        slot: 0,
        device: Box::new(gate),
    });
    off.send(EngineCommand::SetPlan(Box::new(plan(
        TempoMap::constant(120.0),
        &[],
        1,
        None,
        16.0,
    ))));
    render_blocks(&mut off, 1_024, 256);
    assert_eq!(starts.load(Ordering::Relaxed), 0);
    off.send(EngineCommand::Play);
    render_blocks(&mut off, 1_024, 256);
    assert_eq!(starts.load(Ordering::Relaxed), 1);
    // Already playing: no new start.
    off.send(EngineCommand::Play);
    render_blocks(&mut off, 256, 256);
    assert_eq!(starts.load(Ordering::Relaxed), 1);
    off.send(EngineCommand::Stop { return_to: 0.0 });
    render_blocks(&mut off, 256, 256);
    off.send(EngineCommand::Play);
    render_blocks(&mut off, 256, 256);
    assert_eq!(
        starts.load(Ordering::Relaxed),
        2,
        "a second play starts again"
    );
    // A count-in starts the transport when it ends.
    off.send(EngineCommand::Stop { return_to: 0.0 });
    off.send(EngineCommand::PlayCountIn { bars: 1 });
    render_blocks(&mut off, 48_000 * 3, 256);
    assert_eq!(starts.load(Ordering::Relaxed), 3);
}
