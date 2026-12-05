//! Finding VST3 plugins and listing what each file holds.

use std::ffi::c_char;
use std::path::{Path, PathBuf};

use vst3::Steinberg::{
    IPluginFactory2, IPluginFactory2Trait, IPluginFactoryTrait, PClassInfo, PClassInfo2,
    PFactoryInfo, kResultOk,
};

use crate::error::Vst3Error;
use crate::info::Vst3PluginInfo;
use crate::module::Module;
use crate::uid::id_of;

/// Folders are searched this deep for `.vst3` files (vendors nest them).
const MAX_DEPTH: usize = 4;

/// Where VST3 plugins are looked for.
///
/// `PEEL_VST3_PATH` (a path list, possibly empty) replaces the standard
/// folders, which development runs and tests use to keep installed plugins
/// out. Otherwise:
///
/// - macOS: `~/Library/Audio/Plug-Ins/VST3`, `/Library/Audio/Plug-Ins/VST3`
/// - Windows: `%COMMONPROGRAMFILES%\VST3`, `%LOCALAPPDATA%\Programs\Common\VST3`
/// - Linux and others: `~/.vst3`, `/usr/lib/vst3`, `/usr/local/lib/vst3`
pub fn search_paths() -> Vec<PathBuf> {
    if let Some(list) = std::env::var_os("PEEL_VST3_PATH") {
        return std::env::split_paths(&list)
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let var = |n: &str| std::env::var_os(n).map(PathBuf::from);
    let mut out = Vec::new();
    if cfg!(target_os = "macos") {
        out.extend(home.map(|h| h.join("Library/Audio/Plug-Ins/VST3")));
        out.push("/Library/Audio/Plug-Ins/VST3".into());
    } else if cfg!(target_os = "windows") {
        out.extend(var("COMMONPROGRAMFILES").map(|p| p.join("VST3")));
        out.extend(var("LOCALAPPDATA").map(|p| p.join("Programs").join("Common").join("VST3")));
    } else {
        out.extend(home.map(|h| h.join(".vst3")));
        out.push("/usr/lib/vst3".into());
        out.push("/usr/local/lib/vst3".into());
    }
    out
}

fn is_vst3(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("vst3"))
}

fn collect(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if is_vst3(&path) {
            // A bundle is a directory; never look inside it for more.
            out.push(path);
        } else if depth < MAX_DEPTH && path.is_dir() {
            collect(&path, depth + 1, out);
        }
    }
}

/// Every `.vst3` file or bundle under `dirs`, sorted and de-duplicated. An
/// entry of `dirs` that is itself a `.vst3` path is included as is.
pub fn candidate_files(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for dir in dirs {
        if is_vst3(dir) && dir.exists() {
            found.push(dir.clone());
        } else {
            collect(dir, 0, &mut found);
        }
    }
    found.sort();
    found.dedup();
    found
}

pub(crate) fn text(chars: &[c_char]) -> String {
    let bytes: Vec<u8> = chars
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).trim().to_string()
}

/// The category of the classes that are plugins (as opposed to their
/// controllers and other helper classes).
pub(crate) const AUDIO_MODULE: &str = "Audio Module Class";

/// Lists the plugins in the VST3 file or bundle at `path`. This loads the
/// library, which runs its code, but creates no plugin.
pub fn scan_file(path: &Path) -> Result<Vec<Vst3PluginInfo>, Vst3Error> {
    let module = Module::load(path)?;
    let factory = module.factory();
    let mut vendor = String::new();
    let mut finfo: PFactoryInfo = unsafe { std::mem::zeroed() };
    if unsafe { factory.getFactoryInfo(&mut finfo) } == kResultOk {
        vendor = text(&finfo.vendor);
    }
    let factory2 = factory.cast::<IPluginFactory2>();
    let mut out = Vec::new();
    for i in 0..unsafe { factory.countClasses() } {
        let mut info: PClassInfo = unsafe { std::mem::zeroed() };
        if unsafe { factory.getClassInfo(i, &mut info) } != kResultOk
            || text(&info.category) != AUDIO_MODULE
        {
            continue;
        }
        let mut plugin = Vst3PluginInfo {
            id: id_of(&info.cid),
            name: text(&info.name),
            vendor: vendor.clone(),
            version: String::new(),
            sdk_version: String::new(),
            subcategories: String::new(),
            path: path.to_path_buf(),
            instrument: false,
        };
        if let Some(f2) = &factory2 {
            let mut info2: PClassInfo2 = unsafe { std::mem::zeroed() };
            if unsafe { f2.getClassInfo2(i, &mut info2) } == kResultOk {
                plugin.subcategories = text(&info2.subCategories);
                plugin.version = text(&info2.version);
                plugin.sdk_version = text(&info2.sdkVersion);
                let v = text(&info2.vendor);
                if !v.is_empty() {
                    plugin.vendor = v;
                }
            }
        }
        plugin.instrument = plugin
            .subcategories
            .split('|')
            .any(|s| s.eq_ignore_ascii_case("Instrument"));
        out.push(plugin);
    }
    Ok(out)
}
