//! The audio-thread surface of `AuDevice` must not allocate.
//!
//! This binary installs a global allocator that counts the allocator calls
//! the current thread makes while armed. The Audio Unit's own allocations
//! do not go through it. Only Apple's units are loaded.
#![cfg(target_os = "macos")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use peel_dsp::{Device, DeviceEvent, EventKind, ProcessContext};
use peel_host_au::{AuDevice, AuPluginInfo, MANUFACTURER_APPLE};

const SR: f32 = 48_000.0;
const BLOCK: usize = 256;

fn apple(id: &str) -> AuPluginInfo {
    peel_host_au::list_manufacturer(MANUFACTURER_APPLE)
        .into_iter()
        .find(|u| u.id == id)
        .unwrap()
}

struct Counting;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<u64> = const { Cell::new(0) };
}

fn note() {
    let _ = ARMED.try_with(|armed| {
        if armed.get() {
            let _ = COUNT.try_with(|c| c.set(c.get() + 1));
        }
    });
}

// SAFETY: forwards to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note();
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note();
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

fn count_allocations(f: impl FnOnce()) -> u64 {
    COUNT.set(0);
    ARMED.set(true);
    f();
    ARMED.set(false);
    COUNT.get()
}

fn at(offset: u32, kind: EventKind) -> DeviceEvent {
    DeviceEvent { offset, kind }
}

#[test]
fn counting_allocator_sees_allocations() {
    let n = count_allocations(|| drop(std::hint::black_box(vec![1u8; 64])));
    assert!(n >= 2, "{n}");
}

fn every_event() -> Vec<DeviceEvent> {
    (0..2_000u32)
        .flat_map(|i| {
            let o = i * BLOCK as u32 / 2_000;
            let key = 40 + (i % 40) as u8;
            [
                at(
                    o,
                    EventKind::NoteOn {
                        key,
                        velocity: 0.8,
                        voice: i,
                    },
                ),
                at(
                    o,
                    EventKind::PitchBend {
                        semitones: (i % 5) as f32 - 2.0,
                    },
                ),
                at(o, EventKind::PitchBendRange { semitones: 12.0 }),
                at(o, EventKind::ChannelPressure { value: 0.5 }),
                at(o, EventKind::PolyPressure { key, value: 0.7 }),
                at(
                    o,
                    EventKind::VoiceExpression {
                        voice: i,
                        pitch: 1.0,
                        pressure: 0.2,
                        timbre: 0.6,
                    },
                ),
                at(o, EventKind::ResetExpression),
                at(
                    o,
                    EventKind::Controller {
                        number: (i % 120) as u8,
                        value: 0.5,
                    },
                ),
                at(o, EventKind::Param { id: 0, value: 0.5 }),
                at(
                    o,
                    EventKind::NoteOff {
                        key,
                        velocity: 0.5,
                        voice: i,
                    },
                ),
            ]
        })
        .chain([
            at(BLOCK as u32 - 2, EventKind::AllNotesOff),
            at(BLOCK as u32 - 1, EventKind::AllSoundOff),
        ])
        .collect()
}

fn check(id: &str) {
    let mut dev = AuDevice::load(&apple(id), SR, BLOCK).unwrap();
    let ctx = ProcessContext::new(SR);
    let (mut l, mut r) = (vec![0.1; BLOCK], vec![0.1; BLOCK]);
    let events = every_event();
    let param = dev.descriptor().params.first().map(|p| (p.id, p.default));
    dev.process(&ctx, &[], &mut l, &mut r);
    let n = count_allocations(|| {
        for _ in 0..4 {
            dev.process(&ctx, &events, &mut l, &mut r);
            dev.process(&ctx, &[], &mut l, &mut r);
            if let Some((id, v)) = param {
                dev.set_param(id, v);
                let _ = dev.param(id);
            }
            let _ = (dev.latency(), dev.tail_seconds());
        }
    });
    assert_eq!(n, 0, "{id}");
}

#[test]
fn instrument_processing_does_not_allocate() {
    check("aumu/dls /appl");
}

#[test]
fn effect_processing_does_not_allocate() {
    check("aufx/dely/appl");
}
