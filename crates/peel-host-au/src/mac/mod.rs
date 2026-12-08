//! The macOS side: the component registry and live instances.

pub(crate) mod descriptor;
pub(crate) mod device;
mod editor;
mod unit;

use std::ptr::NonNull;

use objc2_audio_toolbox::{
    AudioComponent, AudioComponentCopyName, AudioComponentDescription, AudioComponentFindNext,
    AudioComponentGetDescription, AudioComponentGetVersion,
};
use objc2_core_foundation::{CFRetained, CFString};

use crate::info::{AuCodes, AuPluginInfo, TYPE_EFFECT, TYPE_INSTRUMENT, TYPE_MUSIC_EFFECT};

/// Walks the registry for one component type.
fn components(kind: u32, manufacturer: Option<u32>) -> Vec<AudioComponent> {
    let mut desc = AudioComponentDescription {
        componentType: kind,
        componentSubType: 0,
        componentManufacturer: manufacturer.unwrap_or(0),
        componentFlags: 0,
        componentFlagsMask: 0,
    };
    let mut out = Vec::new();
    let mut at: AudioComponent = std::ptr::null_mut();
    loop {
        // SAFETY: `desc` outlives the call; a null start begins the walk.
        at = unsafe { AudioComponentFindNext(at, NonNull::from(&mut desc)) };
        if at.is_null() || out.len() > 10_000 {
            break;
        }
        out.push(at);
    }
    out
}

/// The registry's description of a component.
pub(crate) fn codes_of(component: AudioComponent) -> Option<AuCodes> {
    let mut desc = AudioComponentDescription {
        componentType: 0,
        componentSubType: 0,
        componentManufacturer: 0,
        componentFlags: 0,
        componentFlagsMask: 0,
    };
    // SAFETY: `component` came from the registry and `desc` is writable.
    let status = unsafe { AudioComponentGetDescription(component, NonNull::from(&mut desc)) };
    (status == 0).then_some(AuCodes {
        kind: desc.componentType,
        subtype: desc.componentSubType,
        manufacturer: desc.componentManufacturer,
    })
}

fn name_of(component: AudioComponent) -> String {
    let mut name: *const CFString = std::ptr::null();
    // SAFETY: the out pointer is valid; a returned name is +1 retained.
    let status = unsafe { AudioComponentCopyName(component, NonNull::from(&mut name)) };
    match NonNull::new(name as *mut CFString) {
        Some(name) if status == 0 => {
            // SAFETY: "Copy" functions return an owned reference.
            let name = unsafe { CFRetained::from_raw(name) };
            name.to_string()
        }
        _ => String::new(),
    }
}

fn version_of(component: AudioComponent) -> u32 {
    let mut version = 0u32;
    // SAFETY: the out pointer is valid.
    let status = unsafe { AudioComponentGetVersion(component, NonNull::from(&mut version)) };
    if status == 0 { version } else { 0 }
}

pub(crate) fn list(manufacturer: Option<u32>) -> Vec<AuPluginInfo> {
    let mut out = Vec::new();
    for kind in [TYPE_INSTRUMENT, TYPE_EFFECT, TYPE_MUSIC_EFFECT] {
        for component in components(kind, manufacturer) {
            let Some(codes) = codes_of(component) else {
                continue;
            };
            out.push(AuPluginInfo::new(
                codes,
                &name_of(component),
                version_of(component),
            ));
        }
    }
    out
}

/// The registry entry for `codes`, if it is installed.
pub(crate) fn find(codes: AuCodes) -> Option<AudioComponent> {
    components(codes.kind, Some(codes.manufacturer))
        .into_iter()
        .find(|c| codes_of(*c) == Some(codes))
}
