//! Third-party CLAP plugins: discovery, instances and saved state.
//!
//! Scanning runs on a background thread, in a separate process when the
//! `peel-clap-scan` helper sits next to the executable (so a crashing plugin
//! cannot take the app down), otherwise in process. Instances are created on
//! the control thread, restored from their saved state, and wrapped as
//! ordinary [`peel_dsp::Device`]s for the engine.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use base64::Engine as _;
use peel_document::{DeviceInstance, Id};
use peel_dsp::Device;
use peel_host_clap::{ClapDevice, ClapHandle, ClapPluginInfo, ClapRole, ScanCache, ScanFailure};

/// What one background scan found.
struct ScanOutcome {
    plugins: Vec<ClapPluginInfo>,
    quarantined: Vec<ScanFailure>,
}

/// Scans `dirs`, each file in a child process when the `peel-clap-scan`
/// helper is there (in this process otherwise), through the cache at
/// `cache` when given. With `retry`, quarantined files run again.
fn scan_folders(dirs: &[PathBuf], cache: Option<&Path>, retry: bool) -> ScanOutcome {
    let scanner = peel_host_clap::default_scanner_path();
    let scan_one = |file: &Path| match &scanner {
        Some(scanner) => peel_host_clap::scan_file_isolated(scanner, file, Duration::from_secs(15)),
        None => peel_host_clap::scan_file(file),
    };
    let Some(path) = cache else {
        let mut report = peel_host_clap::ScanReport::default();
        for file in peel_host_clap::candidate_files(dirs) {
            match scan_one(&file) {
                Ok(mut plugins) => report.plugins.append(&mut plugins),
                Err(e) => log::warn!("CLAP scan: {e}"),
            }
        }
        return ScanOutcome {
            plugins: report.plugins,
            quarantined: Vec::new(),
        };
    };
    let mut cache = ScanCache::load(path);
    // A plugin that took the app down during the last scan stays out.
    let marker = path.with_extension("scanning");
    cache.take_crash_marker(&marker);
    if retry {
        cache.release_all();
    }
    // Only a scan in this process can take it down; with the helper, a
    // quit during a scan must not blame the plugin being scanned.
    let report = if scanner.is_some() {
        cache.scan(dirs, scan_one)
    } else {
        cache.scan_guarded(dirs, &marker, scan_one)
    };
    log::info!(
        "CLAP scan: {} files from the cache, {} quarantined",
        report.from_cache,
        report.failures.len()
    );
    if let Err(e) = cache.save(path) {
        log::warn!("could not save the plugin scan cache: {e}");
    }
    ScanOutcome {
        plugins: report.plugins,
        quarantined: cache.quarantined(),
    }
}

/// Device type id for a plugin.
pub fn type_id_for(info: &PluginInfo) -> String {
    info.type_id()
}

/// A plugin format the host can load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginFormat {
    Clap,
}

impl PluginFormat {
    /// The start of device type ids in this format, with its colon.
    pub fn prefix(self) -> &'static str {
        match self {
            PluginFormat::Clap => "clap:",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            PluginFormat::Clap => "CLAP",
        }
    }

    /// The format of a device type id, when it names a plugin.
    pub fn of(type_id: &str) -> Option<PluginFormat> {
        [PluginFormat::Clap]
            .into_iter()
            .find(|f| type_id.starts_with(f.prefix()))
    }
}

/// An installed plugin, whatever its format.
#[derive(Clone, Debug)]
pub struct PluginInfo {
    pub format: PluginFormat,
    /// The format's own id: a CLAP id such as `com.vendor.synth`.
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub description: String,
    pub instrument: bool,
    /// It could be probed and is an instrument or an audio effect.
    pub hostable: bool,
    pub has_gui: bool,
}

impl PluginInfo {
    fn from_clap(p: &ClapPluginInfo) -> PluginInfo {
        PluginInfo {
            format: PluginFormat::Clap,
            id: p.id.clone(),
            name: p.name.clone(),
            vendor: p.vendor.clone(),
            description: p.description.clone(),
            instrument: p.is_instrument(),
            hostable: p.is_hostable(),
            has_gui: p.has_gui,
        }
    }

    /// The device type id its instances report, e.g. `clap:com.vendor.synth`.
    pub fn type_id(&self) -> String {
        format!("{}{}", self.format.prefix(), self.id)
    }

    pub fn is_instrument(&self) -> bool {
        self.instrument
    }

    pub fn is_effect(&self) -> bool {
        !self.instrument
    }

    pub fn is_hostable(&self) -> bool {
        self.hostable
    }
}

/// The main-thread side of a live plugin instance.
#[derive(Clone)]
pub enum PluginHandle {
    Clap(ClapHandle),
}

impl PluginHandle {
    /// The CLAP instance, for its window.
    pub fn clap(&self) -> Option<&ClapHandle> {
        match self {
            PluginHandle::Clap(h) => Some(h),
        }
    }

    pub fn descriptor(&self) -> &'static peel_dsp::DeviceDescriptor {
        match self {
            PluginHandle::Clap(h) => h.descriptor(),
        }
    }

    /// The plugin's name.
    pub fn name(&self) -> &str {
        match self {
            PluginHandle::Clap(h) => &h.info().name,
        }
    }

    pub fn param(&self, id: peel_dsp::ParamId) -> Option<f32> {
        match self {
            PluginHandle::Clap(h) => h.param(id),
        }
    }

    pub fn param_text(&self, id: peel_dsp::ParamId, value: f32) -> Option<String> {
        match self {
            PluginHandle::Clap(h) => h.param_text(id, value),
        }
    }

    pub fn idle(&self) -> peel_host_clap::IdleReport {
        match self {
            PluginHandle::Clap(h) => h.idle(),
        }
    }

    pub fn save_state(&self) -> Result<Vec<u8>, String> {
        match self {
            PluginHandle::Clap(h) => h.save_state().map_err(|e| e.to_string()),
        }
    }
}

#[derive(Default)]
pub struct PluginRegistry {
    rx: Option<Receiver<ScanOutcome>>,
    plugins: Vec<ClapPluginInfo>,
    /// The same plugins, format aside, for the browser and tools.
    infos: Vec<PluginInfo>,
    scanned: bool,
    /// Scan on the first `poll` rather than straight away, so a cache can
    /// be set first.
    scan_pending: bool,
    /// Where scans are remembered between runs; `None` scans everything
    /// every time.
    cache: Option<PathBuf>,
    /// Files that failed to scan, now kept out of scans.
    quarantined: Vec<ScanFailure>,
    handles: HashMap<Id, PluginHandle>,
    /// Instances that failed to load; not retried until the next scan.
    failed: HashSet<Id>,
    /// What plugins asked of their windows, for the app.
    gui_events: Vec<(Id, PluginWindowEvent)>,
}

/// What live plugins reported in one `idle`, by device.
#[derive(Default)]
pub struct PluginIdle {
    /// Want to be prepared again.
    pub restart: Vec<Id>,
    /// Changed parameter values themselves (in their own window, say).
    pub params_changed: Vec<Id>,
    /// Have unsaved changes of their own.
    pub state_dirty: Vec<Id>,
}

/// A plugin's request about its window, collected by `idle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginWindowEvent {
    /// Resize the embedded window to this size.
    Resize(u32, u32),
    /// The plugin's own window closed.
    Closed,
}

impl PluginRegistry {
    /// Scans the standard plugin folders in the background, starting on
    /// the first [`poll`](Self::poll).
    pub fn start_scan() -> PluginRegistry {
        PluginRegistry {
            scan_pending: true,
            ..Default::default()
        }
    }

    /// Remembers scans in `path` (see [`ScanCache`]), so later scans only
    /// run new or changed plugin files and keep failed ones out.
    pub fn set_cache(&mut self, path: Option<PathBuf>) {
        self.cache = path;
    }

    /// Scans again in the background; live instances are unaffected.
    pub fn rescan(&mut self) {
        self.scan(false);
    }

    /// Scans again, trying quarantined files once more too.
    pub fn retry_quarantined(&mut self) {
        self.scan(true);
    }

    fn scan(&mut self, retry: bool) {
        let (tx, rx) = channel();
        let cache = self.cache.clone();
        std::thread::Builder::new()
            .name("peel-plugin-scan".into())
            .spawn(move || {
                let _ = tx.send(scan_folders(
                    &peel_host_clap::search_paths(),
                    cache.as_deref(),
                    retry,
                ));
            })
            .ok();
        self.rx = Some(rx);
        self.scan_pending = false;
        self.scanned = false;
    }

    /// Files that failed to scan and are kept out until they change or
    /// [`retry_quarantined`](Self::retry_quarantined).
    pub fn quarantined(&self) -> &[ScanFailure] {
        &self.quarantined
    }

    /// Uses `plugins` as the installed set (tests, or a cached scan).
    pub fn set(&mut self, plugins: Vec<ClapPluginInfo>) {
        self.rx = None;
        self.scan_pending = false;
        self.accept(plugins);
    }

    fn accept(&mut self, mut plugins: Vec<ClapPluginInfo>) {
        plugins.retain(|p| matches!(p.role, ClapRole::Instrument | ClapRole::AudioEffect));
        plugins.sort_by_key(|p| p.name.to_lowercase());
        plugins.dedup_by(|a, b| a.id == b.id);
        log::info!("found {} CLAP plugins", plugins.len());
        self.infos = plugins.iter().map(PluginInfo::from_clap).collect();
        self.plugins = plugins;
        self.scanned = true;
        self.failed.clear();
    }

    /// An empty registry that never scans (tests, headless tools).
    pub fn disabled() -> PluginRegistry {
        PluginRegistry {
            scanned: true,
            ..Default::default()
        }
    }

    /// Takes a finished scan. Returns true when new plugins arrived.
    pub fn poll(&mut self) -> bool {
        if self.scan_pending {
            self.rescan();
        }
        let Some(rx) = &self.rx else { return false };
        match rx.try_recv() {
            Ok(outcome) => {
                self.rx = None;
                self.quarantined = outcome.quarantined;
                self.accept(outcome.plugins);
                true
            }
            Err(_) => false,
        }
    }

    pub fn plugins(&self) -> &[PluginInfo] {
        &self.infos
    }

    pub fn is_scanning(&self) -> bool {
        !self.scanned
    }

    fn info(&self, type_id: &str) -> Option<&ClapPluginInfo> {
        let id = type_id.strip_prefix("clap:")?;
        self.plugins.iter().find(|p| p.id == id)
    }

    /// Creates a plugin instance for `inst`, restoring its saved state.
    pub fn create(
        &mut self,
        inst: &DeviceInstance,
        sample_rate: f32,
        max_block: usize,
    ) -> Result<Box<dyn Device>, String> {
        if self.failed.contains(&inst.id) {
            return Err(format!("{} failed to load", inst.type_id));
        }
        let dev = match self.instantiate(inst, sample_rate, max_block) {
            Ok(d) => d,
            Err(e) => {
                if self.info(&inst.type_id).is_some() {
                    self.failed.insert(inst.id);
                }
                return Err(e);
            }
        };
        self.handles
            .insert(inst.id, PluginHandle::Clap(dev.handle()));
        Ok(Box::new(dev))
    }

    /// A separate instance for offline rendering. The caller keeps the
    /// handle alive on the main thread for as long as the device runs.
    pub fn create_offline(
        &self,
        inst: &DeviceInstance,
        sample_rate: f32,
        max_block: usize,
    ) -> Result<(Box<dyn Device>, PluginHandle), String> {
        let dev = self.instantiate(inst, sample_rate, max_block)?;
        dev.set_offline_render(true);
        let handle = PluginHandle::Clap(dev.handle());
        Ok((Box::new(dev), handle))
    }

    fn instantiate(
        &self,
        inst: &DeviceInstance,
        sample_rate: f32,
        max_block: usize,
    ) -> Result<ClapDevice, String> {
        let info = self
            .info(&inst.type_id)
            .ok_or_else(|| format!("{} is not installed", inst.type_id))?
            .clone();
        let mut dev = ClapDevice::load(&info, sample_rate, max_block).map_err(|e| e.to_string())?;
        if let Some(state) = &inst.state {
            match base64::engine::general_purpose::STANDARD.decode(state) {
                Ok(bytes) => {
                    if let Err(e) = dev.load_state(&bytes) {
                        log::warn!("{}: could not restore state: {e}", info.name);
                    }
                }
                Err(e) => log::warn!("{}: corrupt saved state: {e}", info.name),
            }
        }
        Ok(dev)
    }

    /// The plugin's own display text for a parameter value.
    pub fn param_text(&self, device: Id, id: peel_dsp::ParamId, value: f32) -> Option<String> {
        self.handles.get(&device)?.param_text(id, value)
    }

    pub fn forget(&mut self, device: Id) {
        self.handles.remove(&device);
    }

    /// Main-thread housekeeping every plugin asks for; call once a frame.
    pub fn idle(&mut self) -> PluginIdle {
        let mut out = PluginIdle::default();
        for (&id, handle) in &self.handles {
            let report = handle.idle();
            if report.restart_requested {
                out.restart.push(id);
            }
            if report.params_changed {
                out.params_changed.push(id);
            }
            if report.state_dirty {
                out.state_dirty.push(id);
            }
            if let Some((w, h)) = report.gui_resize {
                self.gui_events.push((id, PluginWindowEvent::Resize(w, h)));
            }
            if report.gui_closed {
                self.gui_events.push((id, PluginWindowEvent::Closed));
            }
        }
        out
    }

    /// The live instance for device `id`.
    pub fn handle(&self, device: Id) -> Option<&PluginHandle> {
        self.handles.get(&device)
    }

    /// Window requests since the last call.
    pub fn take_gui_events(&mut self) -> Vec<(Id, PluginWindowEvent)> {
        std::mem::take(&mut self.gui_events)
    }

    /// Current state of every live plugin instance, base64-encoded.
    pub fn capture_states(&self) -> Vec<(Id, String)> {
        self.handles
            .iter()
            .filter_map(|(id, h)| {
                h.save_state()
                    .ok()
                    .map(|b| (*id, base64::engine::general_purpose::STANDARD.encode(b)))
            })
            .collect()
    }
}
