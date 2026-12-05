//! Remembering scans between runs, and keeping bad plugins out.
//!
//! Scanning runs every plugin's code in a child process, which takes time
//! for each file. A [`ScanCache`] remembers what each file held, keyed by
//! the path and a fingerprint of its binary (size and modification time),
//! so a later scan only runs the files that are new or changed.
//!
//! A file whose scan failed (it crashed, hung, refused to load or is not a
//! plugin) is remembered as failed: it is *quarantined*, skipped by later
//! scans and reported again without being run, until its binary changes
//! (an update usually fixes it) or [`ScanCache::release`] lets it be tried
//! again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::error::ClapError;
use crate::info::ClapPluginInfo;
use crate::module::resolve_binary;
use crate::scan::{ScanFailure, ScanReport, candidate_files};

/// Bumped when the cached format or what a scan records changes.
const FORMAT: u32 = 1;

/// What identifies one build of a plugin file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Fingerprint {
    size: u64,
    /// Nanoseconds since the Unix epoch.
    modified: u128,
}

fn fingerprint(path: &Path) -> Option<Fingerprint> {
    // The binary inside a bundle, or the path itself for a layout this
    // does not know (another format's bundle).
    let binary = resolve_binary(path).unwrap_or_else(|_| path.to_path_buf());
    let meta = std::fs::metadata(binary).ok()?;
    let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(Fingerprint {
        size: meta.len(),
        modified: modified.as_nanos(),
    })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum Outcome<T> {
    Plugins(Vec<T>),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Entry<T> {
    fingerprint: Fingerprint,
    outcome: Outcome<T>,
}

/// What earlier scans found, file by file. `T` describes one plugin: CLAP
/// plugins by default, or another format's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScanCache<T = ClapPluginInfo> {
    format: u32,
    /// The host version that wrote it: another version may record plugins
    /// differently, so it scans afresh.
    host: String,
    files: BTreeMap<PathBuf, Entry<T>>,
}

impl<T: Clone + Serialize + DeserializeOwned> Default for ScanCache<T> {
    fn default() -> ScanCache<T> {
        ScanCache::empty()
    }
}

impl<T: Clone + Serialize + DeserializeOwned> ScanCache<T> {
    fn empty() -> ScanCache<T> {
        ScanCache {
            format: FORMAT,
            host: env!("CARGO_PKG_VERSION").to_string(),
            files: BTreeMap::new(),
        }
    }

    /// Reads a cache written by [`save`](Self::save). A missing, damaged or
    /// outdated file gives an empty cache, so everything is scanned.
    pub fn load(path: &Path) -> ScanCache<T> {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<ScanCache<T>>(&bytes).ok())
            .filter(|c| c.format == FORMAT && c.host == env!("CARGO_PKG_VERSION"))
            .unwrap_or_else(ScanCache::empty)
    }

    /// Writes the cache, replacing the file in one step.
    pub fn save(&self, path: &Path) -> Result<(), ClapError> {
        let io = |e: std::io::Error| ClapError::Io {
            path: path.to_path_buf(),
            reason: e.to_string(),
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let json = serde_json::to_vec(self).map_err(|e| ClapError::Io {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, json).map_err(io)?;
        std::fs::rename(&tmp, path).map_err(io)
    }

    /// The files kept out because their scan failed.
    pub fn quarantined(&self) -> Vec<ScanFailure> {
        self.files
            .iter()
            .filter_map(|(path, e)| match &e.outcome {
                Outcome::Failed(error) => Some(ScanFailure {
                    path: path.clone(),
                    error: error.clone(),
                    quarantined: true,
                }),
                Outcome::Plugins(_) => None,
            })
            .collect()
    }

    /// Lets a quarantined file be scanned again. True when it was there.
    pub fn release(&mut self, path: &Path) -> bool {
        let failed = self
            .files
            .get(path)
            .is_some_and(|e| matches!(e.outcome, Outcome::Failed(_)));
        if failed {
            self.files.remove(path);
        }
        failed
    }

    /// Lets every quarantined file be scanned again.
    pub fn release_all(&mut self) {
        self.files
            .retain(|_, e| !matches!(e.outcome, Outcome::Failed(_)));
    }

    /// Quarantines the file a scan was running when the process died, as
    /// noted at `marker` by [`scan_guarded`](Self::scan_guarded). Call it
    /// after loading, before scanning. True when there was one.
    pub fn take_crash_marker(&mut self, marker: &Path) -> bool {
        let Ok(text) = std::fs::read_to_string(marker) else {
            return false;
        };
        let _ = std::fs::remove_file(marker);
        let file = PathBuf::from(text.trim_end());
        let Some(fingerprint) = fingerprint(&file) else {
            return false;
        };
        log::warn!("CLAP scan: {} crashed the last scan", file.display());
        self.files.insert(
            file,
            Entry {
                fingerprint,
                outcome: Outcome::Failed("it crashed Peel Studio while being scanned".into()),
            },
        );
        true
    }

    /// [`scan`](Self::scan), noting each file at `marker` while it runs, so
    /// a plugin that takes the whole process down with it (a scan in this
    /// process) is quarantined by the next
    /// [`take_crash_marker`](Self::take_crash_marker).
    pub fn scan_guarded(
        &mut self,
        dirs: &[PathBuf],
        marker: &Path,
        mut scan_one: impl FnMut(&Path) -> Result<Vec<T>, ClapError>,
    ) -> ScanReport<T> {
        self.scan_files(candidate_files(dirs), |file| {
            let noted = std::fs::write(marker, file.as_os_str().as_encoded_bytes()).is_ok();
            let result = scan_one(file);
            if noted {
                let _ = std::fs::remove_file(marker);
            }
            result
        })
    }

    /// Scans `dirs`, running `scan_one` only on files that are new or
    /// changed since the cache last saw them, and records the results.
    /// Quarantined files are reported as failures without being run. Files
    /// that are gone are forgotten.
    pub fn scan(
        &mut self,
        dirs: &[PathBuf],
        scan_one: impl FnMut(&Path) -> Result<Vec<T>, ClapError>,
    ) -> ScanReport<T> {
        self.scan_files(candidate_files(dirs), scan_one)
    }

    /// [`scan`](Self::scan) over a list of files found some other way (for
    /// another plugin format).
    pub fn scan_files(
        &mut self,
        files: Vec<PathBuf>,
        mut scan_one: impl FnMut(&Path) -> Result<Vec<T>, ClapError>,
    ) -> ScanReport<T> {
        let mut report = ScanReport::default();
        self.files.retain(|path, _| files.contains(path));
        for file in files {
            let print = fingerprint(&file);
            let known = self
                .files
                .get(&file)
                .filter(|e| Some(e.fingerprint) == print)
                .map(|e| e.outcome.clone());
            let outcome = match known {
                Some(outcome) => {
                    report.from_cache += 1;
                    if let Outcome::Failed(error) = &outcome {
                        report.failures.push(ScanFailure {
                            path: file.clone(),
                            error: error.clone(),
                            quarantined: true,
                        });
                    }
                    outcome
                }
                None => {
                    let outcome = match scan_one(&file) {
                        Ok(plugins) => Outcome::Plugins(plugins),
                        // The scanner could not run, which says nothing
                        // about the plugin: report it, but remember nothing.
                        Err(e @ ClapError::ScannerUnavailable(_)) => {
                            log::warn!("CLAP scan: {e}");
                            report.failures.push(ScanFailure {
                                path: file.clone(),
                                error: e.to_string(),
                                quarantined: false,
                            });
                            self.files.remove(&file);
                            continue;
                        }
                        Err(e) => {
                            log::warn!("CLAP scan: {e}");
                            report.failures.push(ScanFailure {
                                path: file.clone(),
                                error: e.to_string(),
                                quarantined: false,
                            });
                            Outcome::Failed(e.to_string())
                        }
                    };
                    // A file that cannot be fingerprinted is scanned again
                    // next time rather than trusted.
                    match print {
                        Some(fingerprint) => {
                            self.files.insert(
                                file.clone(),
                                Entry {
                                    fingerprint,
                                    outcome: outcome.clone(),
                                },
                            );
                        }
                        None => {
                            self.files.remove(&file);
                        }
                    }
                    outcome
                }
            };
            if let Outcome::Plugins(plugins) = outcome {
                report.plugins.extend(plugins);
            }
        }
        report
    }
}
