use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// One plugin (an audio module class) in a VST3 file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Vst3PluginInfo {
    /// The class id as 32 hex digits (see [`crate::id_of`]).
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    /// The SDK the plugin was built with, e.g. `VST 3.7.9`.
    pub sdk_version: String,
    /// Sub-categories such as `Fx|Reverb` or `Instrument|Synth`.
    pub subcategories: String,
    /// The `.vst3` bundle or file.
    pub path: PathBuf,
    pub instrument: bool,
}

impl Vst3PluginInfo {
    /// The device type id its instances report.
    pub fn type_id(&self) -> String {
        format!("vst3:{}", self.id)
    }
}
