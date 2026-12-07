//! The audio-thread surface of `Vst3Device` must not allocate.
//!
//! This binary installs a global allocator that counts the allocator calls
//! the current thread makes while armed. The plugin library has its own
//! allocator and is not counted.

mod fixture;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use fixture::{BLOCK, SR, info};
use peel_dsp::{Device, DeviceEvent, EventKind, ProcessContext};
use peel_host_vst3::Vst3Device;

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

#[test]
fn instrument_processing_does_not_allocate() {
    let mut dev = Vst3Device::load(info("Peel Test Sine"), SR, BLOCK).unwrap();
    let ctx = ProcessContext::new(SR);
    let (mut l, mut r) = (vec![0.0; BLOCK], vec![0.0; BLOCK]);
    // Far more events than the list has room for, then a panic.
    let busy: Vec<DeviceEvent> = (0..5_000u32)
        .map(|i| {
            at(
                i * BLOCK as u32 / 5_000,
                EventKind::NoteOn {
                    key: 40 + (i % 40) as u8,
                    velocity: 0.8,
                    voice: i,
                },
            )
        })
        .collect();
    let panic = [at(0, EventKind::AllNotesOff), at(1, EventKind::AllSoundOff)];
    // Every kind of expression, for every voice just started.
    let expressive: Vec<DeviceEvent> = (0..5_000u32)
        .flat_map(|i| {
            let o = i * BLOCK as u32 / 5_000;
            let key = 40 + (i % 40) as u8;
            [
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
                at(o, EventKind::ClearVoiceExpression { voice: i }),
                at(o, EventKind::ResetExpression),
                at(
                    o,
                    EventKind::Controller {
                        number: (i % 120) as u8,
                        value: 0.5,
                    },
                ),
            ]
        })
        .collect();
    dev.process(&ctx, &[], &mut l, &mut r);
    let n = count_allocations(|| {
        for _ in 0..4 {
            dev.process(&ctx, &busy, &mut l, &mut r);
            dev.process(&ctx, &expressive, &mut l, &mut r);
            dev.process(&ctx, &panic, &mut l, &mut r);
            dev.process(&ctx, &[], &mut l, &mut r);
        }
    });
    assert_eq!(n, 0);
}

#[test]
fn effect_processing_and_parameters_do_not_allocate() {
    let mut dev = Vst3Device::load(info("Peel Test Gain"), SR, BLOCK).unwrap();
    let ctx = ProcessContext::new(SR);
    // A block four times the prepared size goes in pieces.
    let (mut l, mut r) = (vec![0.5; BLOCK * 4], vec![0.5; BLOCK * 4]);
    let changes: Vec<DeviceEvent> = (0..1_000u32)
        .map(|i| {
            at(
                i * (BLOCK as u32 * 4) / 1_000,
                EventKind::Param {
                    id: 0,
                    value: (i % 100) as f32 / 100.0,
                },
            )
        })
        .collect();
    dev.process(&ctx, &[], &mut l, &mut r);
    let n = count_allocations(|| {
        for i in 0..8 {
            dev.set_param(0, i as f32 / 8.0);
            dev.process(&ctx, &changes, &mut l, &mut r);
            let _ = dev.param(0);
        }
    });
    assert_eq!(n, 0);
}

#[test]
fn a_long_block_is_processed_to_its_end() {
    let mut dev = Vst3Device::load(info("Peel Test Gain"), SR, BLOCK).unwrap();
    dev.set_param(0, 1.0);
    let (mut l, mut r) = (vec![0.25; BLOCK * 3 + 7], vec![0.25; BLOCK * 3 + 7]);
    dev.process(&ProcessContext::new(SR), &[], &mut l, &mut r);
    assert!(l.iter().chain(&r).all(|v| (v - 0.5).abs() < 1e-6));
}
