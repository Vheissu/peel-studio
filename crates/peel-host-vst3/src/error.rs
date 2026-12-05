use std::path::PathBuf;

/// Everything that can go wrong while scanning, loading or driving a VST3
/// plugin.
#[derive(Debug, thiserror::Error)]
pub enum Vst3Error {
    #[error("no VST3 binary found in {}", .0.display())]
    NoBinary(PathBuf),
    #[error("cannot load {}: {reason}", path.display())]
    Load { path: PathBuf, reason: String },
    #[error("{} does not export GetPluginFactory", .0.display())]
    NoFactory(PathBuf),
    #[error("{} refused to start (its entry function failed)", .0.display())]
    EntryFailed(PathBuf),
    #[error("{} does not contain the plugin {id}", path.display())]
    PluginNotFound { path: PathBuf, id: String },
    #[error("{name}: {what}")]
    Plugin { name: String, what: String },
    #[error("plugin state: {0}")]
    State(String),
}
