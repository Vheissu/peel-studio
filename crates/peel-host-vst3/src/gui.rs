//! Plugin windows (`IPlugView`).
//!
//! The controller creates a view, the host gives it an `IPlugFrame` to ask
//! for size changes through and a native view to draw into, and takes it
//! away (`removed`) before the window or the plugin goes.
//!
//! Every call here is a main-thread call. The frame's `resizeView` takes no
//! lock: plugins call it from inside `attached` and `onSize`, which run
//! with the instance's lock held.
//!
//! Sizes are in the window system's units: points on macOS, physical
//! pixels on Windows (where the view is told the display's scale).
//!
//! Linux views need the host's run loop (`Linux::IRunLoop`), which is not
//! provided yet, so no window is offered there.

use std::ffi::{CStr, c_void};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComRef, ComWrapper};

use crate::device::Shared;

/// A native view for a plugin to draw its editor in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vst3Window {
    /// An `NSView`.
    Cocoa(*mut c_void),
    /// An `HWND`.
    Win32(*mut c_void),
}

/// The editor's size once open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vst3GuiSize {
    pub width: u32,
    pub height: u32,
    /// The user may resize it.
    pub resizable: bool,
}

/// The view type name this platform's editors embed in, if supported.
pub(crate) fn platform_type() -> Option<&'static CStr> {
    if cfg!(target_os = "macos") {
        Some(c"NSView")
    } else if cfg!(windows) {
        Some(c"HWND")
    } else {
        None
    }
}

pub(crate) fn window_type(window: Vst3Window) -> (&'static CStr, *mut c_void) {
    match window {
        Vst3Window::Cocoa(v) => (c"NSView", v),
        Vst3Window::Win32(h) => (c"HWND", h),
    }
}

pub(crate) fn rect_size(r: &ViewRect) -> (u32, u32) {
    (
        (r.right - r.left).max(0) as u32,
        (r.bottom - r.top).max(0) as u32,
    )
}

pub(crate) fn rect(width: u32, height: u32) -> ViewRect {
    ViewRect {
        left: 0,
        top: 0,
        right: width.min(i32::MAX as u32) as i32,
        bottom: height.min(i32::MAX as u32) as i32,
    }
}

/// Packs a size for [`Shared::gui_resize`]; 0 means none asked for.
pub(crate) fn pack_size(width: u32, height: u32) -> u64 {
    (u64::from(width) << 32) | u64::from(height)
}

pub(crate) fn unpack_size(v: u64) -> Option<(u32, u32)> {
    (v != 0).then_some(((v >> 32) as u32, v as u32))
}

/// The host's side of an open editor: where the plugin asks to be resized.
pub(crate) struct PlugFrame {
    pub(crate) shared: Arc<Shared>,
}

impl Class for PlugFrame {
    type Interfaces = (IPlugFrame,);
}

impl IPlugFrameTrait for PlugFrame {
    unsafe fn resizeView(&self, view: *mut IPlugView, new_size: *mut ViewRect) -> tresult {
        let (Some(view), false) = (unsafe { ComRef::from_raw(view) }, new_size.is_null()) else {
            return kInvalidArgument;
        };
        let (w, h) = rect_size(unsafe { &*new_size });
        if w == 0 || h == 0 {
            return kInvalidArgument;
        }
        // The view takes the size now, as it would when its window
        // follows; the window follows on the next idle.
        let mut current = rect(0, 0);
        let same =
            unsafe { view.getSize(&mut current) } == kResultOk && rect_size(&current) == (w, h);
        if !same {
            unsafe { view.onSize(new_size) };
        }
        self.shared
            .gui_resize
            .store(pack_size(w, h), Ordering::Release);
        kResultTrue
    }
}

/// An open editor. Close it with [`Editor::close`] before the controller
/// goes.
pub(crate) struct Editor {
    pub(crate) view: ComPtr<IPlugView>,
    pub(crate) _frame: ComWrapper<PlugFrame>,
}

impl Editor {
    pub(crate) fn close(self) {
        unsafe {
            self.view.removed();
            self.view.setFrame(std::ptr::null_mut());
        }
    }

    pub(crate) fn size(&self) -> Option<(u32, u32)> {
        let mut r = rect(0, 0);
        if unsafe { self.view.getSize(&mut r) } != kResultOk {
            return None;
        }
        let (w, h) = rect_size(&r);
        (w > 0 && h > 0).then_some((w, h))
    }

    pub(crate) fn resizable(&self) -> bool {
        unsafe { self.view.canResize() == kResultTrue }
    }

    /// Fits the view to `width` × `height` as far as it allows and returns
    /// the size it took, or `None` when it cannot be resized.
    pub(crate) fn set_size(&self, width: u32, height: u32) -> Option<(u32, u32)> {
        if !self.resizable() {
            return None;
        }
        let mut r = rect(width.max(1), height.max(1));
        unsafe {
            self.view.checkSizeConstraint(&mut r);
            (self.view.onSize(&mut r) == kResultOk).then(|| rect_size(&r))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_pack_and_none_is_zero() {
        assert_eq!(unpack_size(pack_size(640, 480)), Some((640, 480)));
        assert_eq!(unpack_size(0), None);
        assert_eq!(rect_size(&rect(10, 20)), (10, 20));
        let r = ViewRect {
            left: 5,
            top: 5,
            right: 1,
            bottom: 1,
        };
        assert_eq!(rect_size(&r), (0, 0));
    }
}
