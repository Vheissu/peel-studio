//! An Audio Unit (version 2 API) host for Peel Studio, on macOS.
//!
//! - [`list`] reads the system's component registry. It creates no plugin
//!   and runs no plugin code.
//! - [`AuDevice`] is a plugin as a [`peel_dsp::Device`]: it renders on the
//!   audio thread, and its [`AuHandle`] does the main-thread work (state,
//!   parameter text, the editor: the unit's own Cocoa view, or Apple's
//!   generic view of its parameters).
//!
//! On other systems the crate builds, lists nothing and loads nothing, so
//! projects that use Audio Units still open there with the device missing.

mod error;
mod info;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(not(target_os = "macos"))]
mod stub;

#[cfg(target_os = "macos")]
pub use mac::device::{AuDevice, AuHandle};
#[cfg(not(target_os = "macos"))]
pub use stub::{AuDevice, AuHandle};

pub use error::AuError;
pub use info::{
    AuCodes, AuEditorSize, AuIdle, AuPluginInfo, MANUFACTURER_APPLE, TYPE_EFFECT, TYPE_INSTRUMENT,
    TYPE_MUSIC_EFFECT,
};

/// Every installed effect, music effect and instrument, in registry order.
/// `PEEL_AU=0` turns Audio Units off: nothing is listed.
pub fn list() -> Vec<AuPluginInfo> {
    if !enabled() {
        return Vec::new();
    }
    list_by(None)
}

/// Like [`list`], but only one manufacturer's units, and regardless of
/// `PEEL_AU` (tests pass [`MANUFACTURER_APPLE`]).
pub fn list_manufacturer(manufacturer: u32) -> Vec<AuPluginInfo> {
    list_by(Some(manufacturer))
}

/// False when `PEEL_AU` is `0`, `off` or `false`.
pub fn enabled() -> bool {
    !matches!(
        std::env::var("PEEL_AU").as_deref(),
        Ok("0") | Ok("off") | Ok("false")
    )
}

#[cfg(target_os = "macos")]
fn list_by(manufacturer: Option<u32>) -> Vec<AuPluginInfo> {
    mac::list(manufacturer)
}

#[cfg(not(target_os = "macos"))]
fn list_by(_manufacturer: Option<u32>) -> Vec<AuPluginInfo> {
    Vec::new()
}

/// The most recently loaded descriptor for `au:<id>`, if an instance of it
/// has been loaded.
pub fn cached_descriptor(type_id: &str) -> Option<&'static peel_dsp::DeviceDescriptor> {
    #[cfg(target_os = "macos")]
    {
        mac::descriptor::cached(type_id)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = type_id;
        None
    }
}
