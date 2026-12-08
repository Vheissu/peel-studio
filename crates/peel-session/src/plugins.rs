//! Third-party CLAP, VST3 and Audio Unit plugins: discovery, instances and
//! saved state.
//!
//! Scanning runs on a background thread, in a separate process when the
//! `peel-clap-scan` helper sits next to the executable (so a crashing plugin
//! cannot take the app down). Without the helper, CLAP files are scanned in
//! process and VST3 files not at all: development builds would otherwise
//! load every VST3 plugin installed into the app. Instances are created on
//! the control thread, restored from their saved state, and wrapped as
//! ordinary [`peel_dsp::Device`]s for the engine.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use base64::Engine as _;
use peel_document::{DeviceInstance, Id};
use peel_dsp::Device;
use peel_host_au::{AuCodes, AuDevice, AuHandle, AuPluginInfo};
use peel_host_clap::{
    ClapDevice, ClapGuiSize, ClapGuiSupport, ClapHandle, ClapPluginInfo, ClapRole, ClapWindow,
    ScanCache, ScanFailure,
};
use peel_host_vst3::{Vst3Device, Vst3Handle, Vst3PluginInfo, Vst3Window};

/// What one background scan found.
struct ScanOutcome {
    plugins: Vec<ClapPluginInfo>,
    vst3: Vec<Vst3PluginInfo>,
    au: Vec<AuPluginInfo>,
    quarantined: Vec<ScanFailure>,
}

/// How long one file may take to scan before it is given up on.
const SCAN_TIMEOUT: Duration = Duration::from_secs(15);

/// Lists the VST3 files under `dirs`, each in the helper `scanner`, through
/// the cache at `cache` when given. Returns the plugins and the files kept
/// out.
fn scan_vst3(
    dirs: &[PathBuf],
    scanner: &Path,
    cache: Option<&Path>,
    retry: bool,
) -> (Vec<Vst3PluginInfo>, Vec<ScanFailure>) {
    let scan_one = |file: &Path| {
        peel_host_clap::scan_file_isolated_as::<Vst3PluginInfo>(
            scanner,
            &["--vst3"],
            file,
            SCAN_TIMEOUT,
        )
    };
    let files = peel_host_vst3::candidate_files(dirs);
    let Some(path) = cache else {
        let mut plugins = Vec::new();
        for file in files {
            match scan_one(&file) {
                Ok(mut found) => plugins.append(&mut found),
                Err(e) => log::warn!("VST3 scan: {e}"),
            }
        }
        return (plugins, Vec::new());
    };
    let mut cache = ScanCache::<Vst3PluginInfo>::load(path);
    if retry {
        cache.release_all();
    }
    let report = cache.scan_files(files, scan_one);
    log::info!(
        "VST3 scan: {} plugins, {} files from the cache, {} quarantined",
        report.plugins.len(),
        report.from_cache,
        report.failures.len()
    );
    if let Err(e) = cache.save(path) {
        log::warn!("could not save the VST3 scan cache: {e}");
    }
    (report.plugins, cache.quarantined())
}

/// Scans `dirs`, each file in a child process when the `peel-clap-scan`
/// helper is there (in this process otherwise), through the cache at
/// `cache` when given. With `retry`, quarantined files run again.
fn scan_folders(dirs: &[PathBuf], cache: Option<&Path>, retry: bool) -> ScanOutcome {
    // The system's Audio Unit registry, read beside the file scans: listing
    // creates no plugin but can take seconds. `PEEL_AU=0` skips it.
    std::thread::scope(|scope| {
        let au = scope.spawn(peel_host_au::list);
        let mut outcome = scan_files(dirs, cache, retry);
        outcome.au = au.join().unwrap_or_default();
        outcome
    })
}

/// The CLAP and VST3 files of [`scan_folders`].
fn scan_files(dirs: &[PathBuf], cache: Option<&Path>, retry: bool) -> ScanOutcome {
    let scanner = peel_host_clap::default_scanner_path();
    let (vst3, mut vst3_failures) = match &scanner {
        Some(scanner) => scan_vst3(
            &peel_host_vst3::search_paths(),
            scanner,
            cache.map(|p| p.with_file_name("vst3-scan.json")).as_deref(),
            retry,
        ),
        None => {
            log::info!("VST3 plugins are only scanned with the scan helper; none found");
            (Vec::new(), Vec::new())
        }
    };
    let mut outcome = scan_clap(dirs, scanner.as_deref(), cache, retry);
    outcome.vst3 = vst3;
    outcome.quarantined.append(&mut vst3_failures);
    outcome
}

/// The CLAP half of [`scan_folders`].
fn scan_clap(
    dirs: &[PathBuf],
    scanner: Option<&Path>,
    cache: Option<&Path>,
    retry: bool,
) -> ScanOutcome {
    let scan_one = |file: &Path| match scanner {
        Some(scanner) => peel_host_clap::scan_file_isolated(scanner, file, SCAN_TIMEOUT),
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
            vst3: Vec::new(),
            au: Vec::new(),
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
        vst3: Vec::new(),
        au: Vec::new(),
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
    Vst3,
    /// Audio Units (macOS). Projects using them still open elsewhere, with
    /// the device missing.
    Au,
}

impl PluginFormat {
    /// The start of device type ids in this format, with its colon.
    pub fn prefix(self) -> &'static str {
        match self {
            PluginFormat::Clap => "clap:",
            PluginFormat::Vst3 => "vst3:",
            PluginFormat::Au => "au:",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            PluginFormat::Clap => "CLAP",
            PluginFormat::Vst3 => "VST3",
            PluginFormat::Au => "AU",
        }
    }

    /// The format of a device type id, when it names a plugin.
    pub fn of(type_id: &str) -> Option<PluginFormat> {
        [PluginFormat::Clap, PluginFormat::Vst3, PluginFormat::Au]
            .into_iter()
            .find(|f| type_id.starts_with(f.prefix()))
    }
}

/// An installed plugin, whatever its format.
#[derive(Clone, Debug)]
pub struct PluginInfo {
    pub format: PluginFormat,
    /// The format's own id: a CLAP id such as `com.vendor.synth`, a VST3
    /// class id as 32 hex digits, or an Audio Unit's codes such as
    /// `aufx/dely/appl`.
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

    fn from_vst3(p: &Vst3PluginInfo) -> PluginInfo {
        PluginInfo {
            format: PluginFormat::Vst3,
            id: p.id.clone(),
            name: p.name.clone(),
            vendor: p.vendor.clone(),
            description: p.subcategories.replace('|', ", "),
            instrument: p.instrument,
            hostable: true,
            // Windows are not hosted for VST3 yet.
            has_gui: false,
        }
    }

    fn from_au(p: &AuPluginInfo) -> PluginInfo {
        PluginInfo {
            format: PluginFormat::Au,
            id: p.id.clone(),
            name: p.name.clone(),
            vendor: p.vendor.clone(),
            description: format!("Audio Unit {}", p.version_text()),
            instrument: p.is_instrument(),
            hostable: true,
            // Every unit has an editor: its own or Apple's generic one.
            has_gui: true,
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
// A handful live at once, so the CLAP variant's size does not matter.
#[allow(clippy::large_enum_variant)]
#[derive(Clone)]
pub enum PluginHandle {
    Clap(ClapHandle),
    Vst3(Vst3Handle),
    Au(AuHandle),
}

impl PluginHandle {
    pub fn descriptor(&self) -> &'static peel_dsp::DeviceDescriptor {
        match self {
            PluginHandle::Clap(h) => h.descriptor(),
            PluginHandle::Vst3(h) => h.descriptor(),
            PluginHandle::Au(h) => h.descriptor(),
        }
    }

    /// The plugin's name.
    pub fn name(&self) -> &str {
        match self {
            PluginHandle::Clap(h) => &h.info().name,
            PluginHandle::Vst3(h) => h.name(),
            PluginHandle::Au(h) => h.name(),
        }
    }

    pub fn param(&self, id: peel_dsp::ParamId) -> Option<f32> {
        match self {
            PluginHandle::Clap(h) => h.param(id),
            PluginHandle::Vst3(h) => h.param(id),
            PluginHandle::Au(h) => h.param(id),
        }
    }

    pub fn param_text(&self, id: peel_dsp::ParamId, value: f32) -> Option<String> {
        match self {
            PluginHandle::Clap(h) => h.param_text(id, value),
            PluginHandle::Vst3(h) => h.param_text(id, value),
            PluginHandle::Au(h) => h.param_text(id, value),
        }
    }

    pub fn idle(&self) -> peel_host_clap::IdleReport {
        match self {
            PluginHandle::Clap(h) => h.idle(),
            PluginHandle::Vst3(h) => {
                let r = h.idle();
                peel_host_clap::IdleReport {
                    restart_requested: r.restart_requested,
                    params_changed: r.params_changed,
                    state_dirty: r.state_dirty,
                    latency_changed: r.latency_changed,
                    gui_resize: r.gui_resize,
                    ..Default::default()
                }
            }
            PluginHandle::Au(h) => {
                let r = h.idle();
                peel_host_clap::IdleReport {
                    params_changed: r.params_changed,
                    gui_resize: r.gui_resize,
                    ..Default::default()
                }
            }
        }
    }

    /// Identifies the instance, so a new one at a freed address is never
    /// taken for an old one (together with the descriptor).
    pub fn instance_key(&self) -> usize {
        match self {
            PluginHandle::Clap(h) => h.instance_key(),
            PluginHandle::Vst3(h) => h.instance_key(),
            PluginHandle::Au(h) => h.instance_key(),
        }
    }

    /// How the plugin can show its own window here. VST3 editors only
    /// embed, and only on macOS and Windows; whether one has an editor at
    /// all is known after the first attempt to open it. Audio Unit editors
    /// embed (macOS).
    pub fn window_support(&self) -> ClapGuiSupport {
        match self {
            PluginHandle::Clap(h) => h.gui_support(),
            PluginHandle::Vst3(h) => ClapGuiSupport {
                embedded: h.has_editor(),
                floating: false,
            },
            PluginHandle::Au(h) => ClapGuiSupport {
                embedded: cfg!(target_os = "macos") && h.has_editor(),
                floating: false,
            },
        }
    }

    /// Opens the plugin's window: embedded in `parent`, or floating when
    /// `parent` is `None` (CLAP only).
    pub fn open_window(
        &self,
        parent: Option<ClapWindow>,
        scale: f64,
        title: &str,
    ) -> Result<ClapGuiSize, String> {
        match self {
            PluginHandle::Clap(h) => h.open_gui(parent, scale, title).map_err(|e| e.to_string()),
            PluginHandle::Vst3(h) => {
                let parent = match parent {
                    Some(ClapWindow::Cocoa(v)) => Vst3Window::Cocoa(v),
                    Some(ClapWindow::Win32(v)) => Vst3Window::Win32(v),
                    Some(ClapWindow::X11(_)) => {
                        return Err("VST3 windows are not supported on Linux yet".into());
                    }
                    None => return Err("it cannot open a window of its own".into()),
                };
                let size = h.open_editor(parent, scale).map_err(|e| e.to_string())?;
                Ok(ClapGuiSize {
                    width: size.width,
                    height: size.height,
                    resizable: size.resizable,
                    floating: false,
                })
            }
            PluginHandle::Au(h) => {
                let Some(ClapWindow::Cocoa(view)) = parent else {
                    return Err("Audio Unit windows only embed, on macOS".into());
                };
                // SAFETY: the app's window outlives the editor; it closes
                // the editor before the window goes.
                let size = unsafe { h.open_editor(view) }.map_err(|e| e.to_string())?;
                Ok(ClapGuiSize {
                    width: size.width,
                    height: size.height,
                    resizable: size.resizable,
                    floating: false,
                })
            }
        }
    }

    /// Closes the plugin's window, if open. Call this before the parent
    /// window goes.
    pub fn close_window(&self) {
        match self {
            PluginHandle::Clap(h) => h.close_gui(),
            PluginHandle::Vst3(h) => h.close_editor(),
            PluginHandle::Au(h) => h.close_editor(),
        }
    }

    /// Fits an embedded window to `width` × `height` as far as the plugin
    /// allows; the size it took, or `None` when it cannot be resized.
    pub fn set_window_size(&self, width: u32, height: u32) -> Option<(u32, u32)> {
        match self {
            PluginHandle::Clap(h) => h.set_gui_size(width, height),
            PluginHandle::Vst3(h) => h.set_editor_size(width, height),
            PluginHandle::Au(h) => h.set_editor_size(width, height),
        }
    }

    /// The window's current size, while open.
    pub fn window_size(&self) -> Option<(u32, u32)> {
        match self {
            PluginHandle::Clap(h) => h.gui_size(),
            PluginHandle::Vst3(h) => h.editor_size(),
            PluginHandle::Au(h) => h.editor_size(),
        }
    }

    pub fn save_state(&self) -> Result<Vec<u8>, String> {
        match self {
            PluginHandle::Clap(h) => h.save_state().map_err(|e| e.to_string()),
            PluginHandle::Vst3(h) => h.save_state().map_err(|e| e.to_string()),
            PluginHandle::Au(h) => h.save_state().map_err(|e| e.to_string()),
        }
    }
}

#[derive(Default)]
pub struct PluginRegistry {
    rx: Option<Receiver<ScanOutcome>>,
    plugins: Vec<ClapPluginInfo>,
    vst3: Vec<Vst3PluginInfo>,
    au: Vec<AuPluginInfo>,
    /// Every format's plugins, for the browser and tools.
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
        let vst3 = std::mem::take(&mut self.vst3);
        let au = std::mem::take(&mut self.au);
        self.accept(plugins, vst3, au);
    }

    /// Uses `plugins` as the installed VST3 set (tests).
    pub fn set_vst3(&mut self, plugins: Vec<Vst3PluginInfo>) {
        self.rx = None;
        self.scan_pending = false;
        let clap = std::mem::take(&mut self.plugins);
        let au = std::mem::take(&mut self.au);
        self.accept(clap, plugins, au);
    }

    /// Uses `plugins` as the installed Audio Unit set (tests).
    pub fn set_au(&mut self, plugins: Vec<AuPluginInfo>) {
        self.rx = None;
        self.scan_pending = false;
        let clap = std::mem::take(&mut self.plugins);
        let vst3 = std::mem::take(&mut self.vst3);
        self.accept(clap, vst3, plugins);
    }

    fn accept(
        &mut self,
        mut plugins: Vec<ClapPluginInfo>,
        mut vst3: Vec<Vst3PluginInfo>,
        mut au: Vec<AuPluginInfo>,
    ) {
        plugins.retain(|p| matches!(p.role, ClapRole::Instrument | ClapRole::AudioEffect));
        plugins.sort_by_key(|p| p.name.to_lowercase());
        plugins.dedup_by(|a, b| a.id == b.id);
        vst3.sort_by_key(|p| p.name.to_lowercase());
        vst3.dedup_by(|a, b| a.id == b.id);
        au.sort_by_key(|p| p.name.to_lowercase());
        au.dedup_by(|a, b| a.id == b.id);
        log::info!(
            "found {} CLAP, {} VST3 and {} Audio Unit plugins",
            plugins.len(),
            vst3.len(),
            au.len()
        );
        self.infos = plugins
            .iter()
            .map(PluginInfo::from_clap)
            .chain(vst3.iter().map(PluginInfo::from_vst3))
            .chain(au.iter().map(PluginInfo::from_au))
            .collect();
        self.infos.sort_by_key(|p| p.name.to_lowercase());
        self.plugins = plugins;
        self.vst3 = vst3;
        self.au = au;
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
                self.accept(outcome.plugins, outcome.vst3, outcome.au);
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

    fn vst3_info(&self, type_id: &str) -> Option<&Vst3PluginInfo> {
        let id = type_id.strip_prefix("vst3:")?;
        self.vst3.iter().find(|p| p.id.eq_ignore_ascii_case(id))
    }

    /// Audio Unit codes are case-sensitive, so the match is exact.
    fn au_info(&self, type_id: &str) -> Option<&AuPluginInfo> {
        let codes = AuCodes::parse(type_id.strip_prefix("au:")?)?;
        self.au.iter().find(|p| p.codes == codes)
    }

    fn installed(&self, type_id: &str) -> bool {
        self.info(type_id).is_some()
            || self.vst3_info(type_id).is_some()
            || self.au_info(type_id).is_some()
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
        let (dev, handle) = match self.instantiate(inst, sample_rate, max_block, false) {
            Ok(d) => d,
            Err(e) => {
                if self.installed(&inst.type_id) {
                    self.failed.insert(inst.id);
                }
                return Err(e);
            }
        };
        self.handles.insert(inst.id, handle);
        Ok(dev)
    }

    /// A separate instance for offline rendering. The caller keeps the
    /// handle alive on the main thread for as long as the device runs.
    pub fn create_offline(
        &self,
        inst: &DeviceInstance,
        sample_rate: f32,
        max_block: usize,
    ) -> Result<(Box<dyn Device>, PluginHandle), String> {
        self.instantiate(inst, sample_rate, max_block, true)
    }

    fn instantiate(
        &self,
        inst: &DeviceInstance,
        sample_rate: f32,
        max_block: usize,
        offline: bool,
    ) -> Result<(Box<dyn Device>, PluginHandle), String> {
        let state = inst.state.as_ref().and_then(|s| {
            base64::engine::general_purpose::STANDARD
                .decode(s)
                .map_err(|e| log::warn!("{}: corrupt saved state: {e}", inst.type_id))
                .ok()
        });
        if let Some(info) = self.au_info(&inst.type_id) {
            let mut dev =
                AuDevice::load(info, sample_rate, max_block).map_err(|e| e.to_string())?;
            if let Some(bytes) = &state
                && let Err(e) = dev.load_state(bytes)
            {
                log::warn!("{}: could not restore state: {e}", info.name);
            }
            if offline {
                dev.set_offline_render(true);
            }
            let handle = PluginHandle::Au(dev.handle());
            return Ok((Box::new(dev), handle));
        }
        if PluginFormat::of(&inst.type_id) == Some(PluginFormat::Au) {
            return Err(format!("{} is not installed", inst.type_id));
        }
        if let Some(info) = self.vst3_info(&inst.type_id) {
            let mut dev =
                Vst3Device::load(info, sample_rate, max_block).map_err(|e| e.to_string())?;
            if let Some(bytes) = &state
                && let Err(e) = dev.load_state(bytes)
            {
                log::warn!("{}: could not restore state: {e}", info.name);
            }
            if offline {
                dev.set_offline_render(true);
            }
            let handle = PluginHandle::Vst3(dev.handle());
            return Ok((Box::new(dev), handle));
        }
        let dev = self.instantiate_clap(inst, sample_rate, max_block)?;
        if offline {
            dev.set_offline_render(true);
        }
        let handle = PluginHandle::Clap(dev.handle());
        Ok((Box::new(dev), handle))
    }

    fn instantiate_clap(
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
