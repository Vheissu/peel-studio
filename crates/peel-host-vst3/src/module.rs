//! Loading a VST3 library and reaching its factory.
//!
//! A library is loaded once per path and shared by every instance from it;
//! its entry function runs on load and its exit function when the last
//! user lets go.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use vst3::ComPtr;
use vst3::Steinberg::IPluginFactory;

use crate::error::Vst3Error;

/// A loaded VST3 library.
pub(crate) struct Module {
    factory: Option<ComPtr<IPluginFactory>>,
    exit: Option<unsafe extern "system" fn() -> bool>,
    /// Released after the exit function has run.
    #[cfg(target_os = "macos")]
    _bundle: mac::Bundle,
    // Dropped last: everything above points into it.
    _library: libloading::Library,
}

// The factory is a COM object the plugin promises to make usable from any
// thread; the rest is plain data.
unsafe impl Send for Module {}
unsafe impl Sync for Module {}

impl Drop for Module {
    fn drop(&mut self) {
        // The factory goes before the library's exit function.
        self.factory = None;
        if let Some(exit) = self.exit {
            unsafe { exit() };
        }
    }
}

/// The library inside `path`: the file itself, or the binary for this
/// platform inside a bundle.
pub(crate) fn binary(path: &Path) -> Result<PathBuf, Vst3Error> {
    if path.is_file() {
        return Ok(path.to_path_buf());
    }
    let contents = path.join("Contents");
    let stem = path.file_stem().unwrap_or_default();
    let candidates: Vec<PathBuf> = if cfg!(target_os = "macos") {
        vec![contents.join("MacOS").join(stem)]
    } else if cfg!(target_os = "windows") {
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64-win"
        } else {
            "x86_64-win"
        };
        vec![
            contents
                .join(arch)
                .join(path.file_name().unwrap_or_default()),
        ]
    } else {
        let arch = if cfg!(target_arch = "aarch64") {
            "aarch64-linux"
        } else {
            "x86_64-linux"
        };
        vec![
            contents
                .join(arch)
                .join(Path::new(stem).with_extension("so")),
        ]
    };
    if let Some(found) = candidates.into_iter().find(|p| p.is_file()) {
        return Ok(found);
    }
    // A macOS bundle whose binary is named differently from the bundle.
    #[cfg(target_os = "macos")]
    if let Ok(entries) = std::fs::read_dir(contents.join("MacOS")) {
        let files: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();
        if let [only] = files.as_slice() {
            return Ok(only.clone());
        }
    }
    Err(Vst3Error::NoBinary(path.to_path_buf()))
}

static LOADED: Mutex<Option<HashMap<PathBuf, Weak<Module>>>> = Mutex::new(None);

impl Module {
    pub(crate) fn factory(&self) -> &ComPtr<IPluginFactory> {
        self.factory.as_ref().expect("factory lives until drop")
    }

    /// The library at `path`, loaded if no one has it loaded already.
    pub(crate) fn load(path: &Path) -> Result<Arc<Module>, Vst3Error> {
        let mut loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
        let map = loaded.get_or_insert_with(HashMap::new);
        if let Some(m) = map.get(path).and_then(Weak::upgrade) {
            return Ok(m);
        }
        let module = Arc::new(Module::open(path)?);
        map.retain(|_, w| w.strong_count() > 0);
        map.insert(path.to_path_buf(), Arc::downgrade(&module));
        Ok(module)
    }

    fn open(path: &Path) -> Result<Module, Vst3Error> {
        let bin = binary(path)?;
        let load_err = |e: libloading::Error| Vst3Error::Load {
            path: path.to_path_buf(),
            reason: e.to_string(),
        };
        let library = unsafe { libloading::Library::new(&bin) }.map_err(load_err)?;
        type Entry = unsafe extern "system" fn(*mut c_void) -> bool;
        type Exit = unsafe extern "system" fn() -> bool;
        type GetFactory = unsafe extern "system" fn() -> *mut IPluginFactory;
        let symbol = |names: &[&[u8]]| -> Option<*mut c_void> {
            names
                .iter()
                .find_map(|n| unsafe { library.get::<*mut c_void>(n) }.ok().map(|s| *s))
        };
        #[cfg(target_os = "macos")]
        let bundle = mac::Bundle::open(path);
        // Entry and exit: the names differ by platform, and some older
        // macOS plugins spell them with a capital.
        let (entry, exit): (Option<*mut c_void>, Option<*mut c_void>) = if cfg!(target_os = "macos")
        {
            (
                symbol(&[b"bundleEntry\0", b"BundleEntry\0"]),
                symbol(&[b"bundleExit\0", b"BundleExit\0"]),
            )
        } else if cfg!(target_os = "windows") {
            (symbol(&[b"InitDll\0"]), symbol(&[b"ExitDll\0"]))
        } else {
            (symbol(&[b"ModuleEntry\0"]), symbol(&[b"ModuleExit\0"]))
        };
        if let Some(entry) = entry {
            let entry: Entry = unsafe { std::mem::transmute(entry) };
            #[cfg(target_os = "macos")]
            let arg = bundle.as_ptr();
            #[cfg(not(target_os = "macos"))]
            let arg = std::ptr::null_mut();
            if !unsafe { entry(arg) } {
                return Err(Vst3Error::EntryFailed(path.to_path_buf()));
            }
        }
        let exit: Option<Exit> =
            exit.map(|e| unsafe { std::mem::transmute::<*mut c_void, Exit>(e) });
        let Some(get) = symbol(&[b"GetPluginFactory\0"]) else {
            if let Some(exit) = exit {
                unsafe { exit() };
            }
            return Err(Vst3Error::NoFactory(path.to_path_buf()));
        };
        let get: GetFactory = unsafe { std::mem::transmute(get) };
        let Some(factory) = (unsafe { ComPtr::from_raw(get()) }) else {
            if let Some(exit) = exit {
                unsafe { exit() };
            }
            return Err(Vst3Error::NoFactory(path.to_path_buf()));
        };
        Ok(Module {
            factory: Some(factory),
            exit,
            #[cfg(target_os = "macos")]
            _bundle: bundle,
            _library: library,
        })
    }
}

#[cfg(target_os = "macos")]
mod mac {
    //! The `CFBundleRef` a macOS plugin's `bundleEntry` expects.

    use std::ffi::c_void;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFURLCreateFromFileSystemRepresentation(
            allocator: *const c_void,
            buffer: *const u8,
            len: isize,
            is_directory: u8,
        ) -> *const c_void;
        fn CFBundleCreate(allocator: *const c_void, url: *const c_void) -> *mut c_void;
        fn CFRelease(cf: *const c_void);
    }

    pub(super) struct Bundle(*mut c_void);

    impl Bundle {
        pub(super) fn open(path: &Path) -> Bundle {
            let bytes = path.as_os_str().as_bytes();
            unsafe {
                let url = CFURLCreateFromFileSystemRepresentation(
                    std::ptr::null(),
                    bytes.as_ptr(),
                    bytes.len() as isize,
                    u8::from(path.is_dir()),
                );
                if url.is_null() {
                    return Bundle(std::ptr::null_mut());
                }
                let bundle = CFBundleCreate(std::ptr::null(), url);
                CFRelease(url);
                Bundle(bundle)
            }
        }

        pub(super) fn as_ptr(&self) -> *mut c_void {
            self.0
        }
    }

    impl Drop for Bundle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }
}
