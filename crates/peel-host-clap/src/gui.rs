//! Plugin windows (`clap.gui`).
//!
//! A plugin draws its own editor. The host gives it a window to draw into
//! (*embedded*: the plugin adds its view to the host's window) or lets it
//! open one itself (*floating*). Embedding is preferred because the host
//! then owns the window's place, title and lifetime; floating is the
//! fallback for plugins that cannot embed.
//!
//! Every call here is a main-thread call, made with the instance's main
//! lock held, from the thread that runs the UI: window systems require it.
//!
//! Sizes are in the window system's units for the API: points on macOS
//! (Cocoa scales for the display itself), physical pixels on Windows and
//! X11.

use std::ffi::{CStr, CString, c_void};
use std::sync::MutexGuard;
use std::sync::atomic::Ordering;

use clap_sys::ext::gui::{
    CLAP_WINDOW_API_COCOA, CLAP_WINDOW_API_WIN32, CLAP_WINDOW_API_X11, clap_plugin_gui,
    clap_window, clap_window_handle,
};

use crate::error::ClapError;
use crate::host::{F_GUI_CLOSED, F_GUI_RESIZE};
use crate::instance::{IdleReport, MainState, PluginShared};
use crate::thread::RoleScope;

/// A native window for a plugin to embed its view in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClapWindow {
    /// An `NSView`.
    Cocoa(*mut c_void),
    /// An `HWND`.
    Win32(*mut c_void),
    /// An X11 window id.
    X11(u64),
}

/// What the plugin's window turned out to be once open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClapGuiSize {
    pub width: u32,
    pub height: u32,
    /// The user may resize it.
    pub resizable: bool,
    /// The plugin opened a window of its own instead of embedding.
    pub floating: bool,
}

/// How a plugin can show its window on this platform.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClapGuiSupport {
    pub embedded: bool,
    pub floating: bool,
}

impl ClapGuiSupport {
    pub fn any(self) -> bool {
        self.embedded || self.floating
    }
}

/// This platform's window API.
fn platform_api() -> &'static CStr {
    if cfg!(target_os = "macos") {
        CLAP_WINDOW_API_COCOA
    } else if cfg!(windows) {
        CLAP_WINDOW_API_WIN32
    } else {
        CLAP_WINDOW_API_X11
    }
}

fn raw_window(window: ClapWindow) -> clap_window {
    let (api, specific) = match window {
        ClapWindow::Cocoa(view) => (CLAP_WINDOW_API_COCOA, clap_window_handle { cocoa: view }),
        ClapWindow::Win32(hwnd) => (CLAP_WINDOW_API_WIN32, clap_window_handle { win32: hwnd }),
        // `c_ulong` is `u64` on some targets only.
        #[allow(clippy::unnecessary_cast)]
        ClapWindow::X11(id) => (
            CLAP_WINDOW_API_X11,
            clap_window_handle {
                x11: id as std::ffi::c_ulong,
            },
        ),
    };
    clap_window {
        api: api.as_ptr(),
        specific,
    }
}

impl PluginShared {
    fn gui_ext(&self) -> Option<&clap_plugin_gui> {
        // SAFETY: null or valid while the plugin is.
        unsafe { self.exts.gui.as_ref() }
    }

    /// Whether the plugin can show a window here, embedded or floating.
    pub(crate) fn gui_support(&self) -> ClapGuiSupport {
        let Some(supported) = self.gui_ext().and_then(|g| g.is_api_supported) else {
            return ClapGuiSupport::default();
        };
        let _main = self.lock_main();
        let _scope = RoleScope::main();
        let api = platform_api().as_ptr();
        // SAFETY: main-thread queries on an initialised plugin.
        unsafe {
            ClapGuiSupport {
                embedded: supported(self.plugin, api, false),
                floating: supported(self.plugin, api, true),
            }
        }
    }

    pub(crate) fn gui_is_open(&self) -> bool {
        self.lock_main().gui.is_some()
    }

    /// Opens the plugin's window: embedded in `parent`, or floating when
    /// `parent` is `None`. `scale` is the display's pixels per point, which
    /// the plugin needs on Windows and X11.
    pub(crate) fn open_gui(
        &self,
        parent: Option<ClapWindow>,
        scale: f64,
        title: &str,
    ) -> Result<ClapGuiSize, ClapError> {
        let unsupported =
            |what: &str| ClapError::Unsupported(format!("{}: {what}", self.plugin_id));
        let gui = *self
            .gui_ext()
            .ok_or_else(|| unsupported("it has no window"))?;
        let mut main = self.lock_main();
        let _scope = RoleScope::main();
        if main.gui.is_some() {
            return Err(ClapError::InvalidArgument(
                "the window is already open".into(),
            ));
        }
        let floating = parent.is_none();
        let api = match parent {
            Some(w) => raw_window(w).api,
            None => platform_api().as_ptr(),
        };
        let (Some(supported), Some(create), Some(destroy), Some(get_size)) =
            (gui.is_api_supported, gui.create, gui.destroy, gui.get_size)
        else {
            return Err(unsupported("its window is incomplete"));
        };
        let p = self.plugin;
        // SAFETY: main-thread calls on an initialised plugin, in the order
        // the CLAP GUI extension sets out.
        unsafe {
            if !supported(p, api, floating) {
                return Err(unsupported(if floating {
                    "it cannot open a window of its own"
                } else {
                    "it cannot embed its window here"
                }));
            }
            if !create(p, api, floating) {
                return Err(unsupported("it refused to create its window"));
            }
            main.gui = Some(floating);
            let fail = |main: &mut MutexGuard<'_, MainState>, what: &str| {
                destroy(p);
                main.gui = None;
                unsupported(what)
            };
            if !cfg!(target_os = "macos")
                && let Some(set_scale) = gui.set_scale
            {
                set_scale(p, scale);
            }
            let (mut width, mut height) = (0u32, 0u32);
            if !get_size(p, &mut width, &mut height) || width == 0 || height == 0 {
                return Err(fail(&mut main, "it did not give its window a size"));
            }
            match parent {
                Some(w) => {
                    let window = raw_window(w);
                    if !gui.set_parent.is_some_and(|f| f(p, &window)) {
                        return Err(fail(&mut main, "it could not attach to the window"));
                    }
                }
                None => {
                    if let (Some(suggest), Ok(title)) = (gui.suggest_title, CString::new(title)) {
                        suggest(p, title.as_ptr());
                    }
                }
            }
            if let Some(show) = gui.show {
                show(p);
            }
            Ok(ClapGuiSize {
                width,
                height,
                resizable: gui.can_resize.is_some_and(|f| f(p)),
                floating,
            })
        }
    }

    /// Closes the plugin's window, if open. Call this before the parent
    /// window goes.
    pub(crate) fn close_gui(&self) {
        let mut main = self.lock_main();
        let _scope = RoleScope::main();
        if main.gui.take().is_none() {
            return;
        }
        let Some(gui) = self.gui_ext() else { return };
        // SAFETY: the window exists; main-thread calls.
        unsafe {
            if let Some(hide) = gui.hide {
                hide(self.plugin);
            }
            if let Some(destroy) = gui.destroy {
                destroy(self.plugin);
            }
        }
    }

    /// Fits an embedded window to `width` × `height` as far as the plugin
    /// allows and returns the size it took, or `None` when it cannot be
    /// resized (put the window back to [`gui_size`](Self::gui_size)).
    pub(crate) fn set_gui_size(&self, width: u32, height: u32) -> Option<(u32, u32)> {
        let main = self.lock_main();
        let _scope = RoleScope::main();
        if main.gui != Some(false) {
            return None;
        }
        let gui = self.gui_ext()?;
        let p = self.plugin;
        let (mut w, mut h) = (width.max(1), height.max(1));
        // SAFETY: the embedded window exists; main-thread calls.
        unsafe {
            if !gui.can_resize.is_some_and(|f| f(p)) {
                return None;
            }
            if let Some(adjust) = gui.adjust_size {
                adjust(p, &mut w, &mut h);
            }
            gui.set_size.is_some_and(|f| f(p, w, h)).then_some((w, h))
        }
    }

    /// The window's current size, while open.
    pub(crate) fn gui_size(&self) -> Option<(u32, u32)> {
        let main = self.lock_main();
        let _scope = RoleScope::main();
        main.gui?;
        let get = self.gui_ext()?.get_size?;
        let (mut w, mut h) = (0, 0);
        // SAFETY: the window exists; main-thread call.
        unsafe { get(self.plugin, &mut w, &mut h) }.then_some((w, h))
    }

    /// The window part of `idle`: requests the plugin made since the last
    /// call. `flags` are the main-thread flags `idle` took.
    pub(crate) fn gui_idle(
        &self,
        report: &mut IdleReport,
        flags: u32,
        mut main: MutexGuard<'_, MainState>,
    ) {
        if flags & F_GUI_CLOSED != 0 && main.gui.take().is_some() {
            // Closed or lost: destroying acknowledges it.
            if let Some(destroy) = self.gui_ext().and_then(|g| g.destroy) {
                // SAFETY: the window was created and not destroyed by us.
                unsafe { destroy(self.plugin) };
            }
            report.gui_closed = true;
        }
        if flags & F_GUI_RESIZE != 0 && main.gui == Some(false) {
            let size = self.host.shared.gui_size.load(Ordering::Acquire);
            report.gui_resize = Some(((size >> 32) as u32, size as u32));
        }
    }
}
