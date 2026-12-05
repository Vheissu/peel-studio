//! A VST3 plugin host for Peel Studio.
//!
//! - [`scan_file`] lists the plugins in a `.vst3` file or bundle without
//!   creating any. Run it in a child process (the app's scan helper does),
//!   since loading a plugin's library runs its code.
//! - [`Vst3Device`] is a plugin as a [`peel_dsp::Device`]: it processes on
//!   the audio thread, and its [`Vst3Handle`] does the main-thread work
//!   (the edit controller, state, parameter text).
//!
//! The processor and controller are connected and kept in step the way the
//! VST3 SDK's own host does, including plugins whose controller is a
//! separate class. [`Vst3Handle::open_editor`] embeds the plugin's own window
//! on macOS and Windows.

// The SDK's enum types differ by platform, so casts that are no-ops here
// are needed elsewhere.
#![allow(clippy::unnecessary_cast)]

mod com;
mod descriptor;
mod device;
mod error;
mod gui;
mod info;
mod module;
mod scan;
mod uid;

pub use descriptor::cached_descriptor;
pub use device::{Vst3Device, Vst3Handle, Vst3Idle};
pub use error::Vst3Error;
pub use gui::{Vst3GuiSize, Vst3Window};
pub use info::Vst3PluginInfo;
pub use scan::{candidate_files, scan_file, search_paths};
pub use uid::{id_of, tuid_of};
