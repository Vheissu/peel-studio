//! A unit's editor: its own Cocoa view when it has one, Apple's generic
//! view of its parameters otherwise. Every call here is a main-thread call.

use std::ffi::c_void;
use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
use objc2::{MainThreadMarker, msg_send, sel};
use objc2_audio_toolbox::{
    AudioUnit, AudioUnitGetProperty, AudioUnitGetPropertyInfo, kAudioUnitProperty_CocoaUI,
    kAudioUnitScope_Global,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};

use crate::AuError;

// AUGenericView lives in CoreAudioKit.
#[link(name = "CoreAudioKit", kind = "framework")]
unsafe extern "C" {}

/// An `AudioUnit`. Plugins declare it in their methods under either of
/// its C names (`ComponentInstanceRecord` or
/// `OpaqueAudioComponentInstance`, by SDK), so messages that pass one go
/// through `objc_msgSend` directly rather than checking the encoding.
#[derive(Clone, Copy)]
struct UnitRef(*mut c_void);

/// `-[factory uiViewForAudioUnit:withSize:]`, returning an autoreleased
/// view.
unsafe fn ui_view_for(factory: &AnyObject, unit: UnitRef) -> Option<Retained<AnyObject>> {
    type Send =
        unsafe extern "C-unwind" fn(*const AnyObject, Sel, *mut c_void, CGSize) -> *mut AnyObject;
    // SAFETY: the method's ABI, with `objc_msgSend` cast to it.
    let send: Send =
        unsafe { std::mem::transmute(objc2::ffi::objc_msgSend as unsafe extern "C-unwind" fn()) };
    let size = CGSize {
        width: 0.0,
        height: 0.0,
    };
    let view = unsafe { send(factory, sel!(uiViewForAudioUnit:withSize:), unit.0, size) };
    // SAFETY: not an alloc/new/copy method, so it returns +0.
    unsafe { Retained::retain_autoreleased(view) }
}

/// `-[[class alloc] initWithAudioUnit:]`, returning +1.
unsafe fn init_with_unit(class: &AnyClass, unit: UnitRef) -> Option<Retained<AnyObject>> {
    type Send = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut c_void) -> *mut AnyObject;
    // SAFETY: as above.
    let send: Send =
        unsafe { std::mem::transmute(objc2::ffi::objc_msgSend as unsafe extern "C-unwind" fn()) };
    let raw: *mut AnyObject = unsafe { msg_send![class, alloc] };
    if raw.is_null() {
        return None;
    }
    // SAFETY: an init method takes ownership of the allocation.
    let view = unsafe { send(raw, sel!(initWithAudioUnit:), unit.0) };
    unsafe { Retained::from_raw(view) }
}

/// An open editor view inside the host's window.
pub(crate) struct Editor {
    view: Retained<AnyObject>,
    /// The size last reported, in points.
    size: (u32, u32),
    pub(crate) generic: bool,
}

// SAFETY: only touched on the main thread; the mutex around it only moves
// it between handles.
unsafe impl Send for Editor {}

fn points(v: f64) -> u32 {
    v.round().clamp(1.0, 16_384.0) as u32
}

impl Editor {
    /// Opens the editor of `unit` in the `NSView` at `parent`.
    ///
    /// # Safety
    /// `unit` is live and `parent` is a live `NSView`, for as long as the
    /// editor is open.
    /// With `generic`, Apple's view even when the unit has its own.
    pub(crate) unsafe fn open(
        unit: AudioUnit,
        parent: *mut c_void,
        generic: bool,
    ) -> Result<Editor, AuError> {
        let Some(_main) = MainThreadMarker::new() else {
            return Err(AuError::Other("editors open on the main thread".into()));
        };
        if parent.is_null() {
            return Err(AuError::Other("there is no window to show it in".into()));
        }
        let unit = UnitRef(unit.cast());
        // SAFETY: as the caller promises.
        let own = if generic {
            None
        } else {
            unsafe { cocoa_view(unit) }
        };
        let (view, generic) = match own {
            Some(v) => (v, false),
            None => (unsafe { generic_view(unit) }?, true),
        };
        let parent = parent.cast::<AnyObject>();
        // SAFETY: `parent` is a live NSView and `view` one of ours.
        let size = unsafe {
            let frame: CGRect = msg_send![&*view, frame];
            let _: () = msg_send![&*view, setFrameOrigin: CGPoint { x: 0.0, y: 0.0 }];
            let _: () = msg_send![&*parent, addSubview: &*view];
            (points(frame.size.width), points(frame.size.height))
        };
        Ok(Editor {
            view,
            size,
            generic,
        })
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The view's size when it changed since the last call.
    pub(crate) fn take_resize(&mut self) -> Option<(u32, u32)> {
        // SAFETY: the view is ours and alive.
        let frame: CGRect = unsafe { msg_send![&*self.view, frame] };
        let now = (points(frame.size.width), points(frame.size.height));
        (now != self.size).then(|| {
            self.size = now;
            now
        })
    }

    /// Fits the generic view to `width` × `height`; a unit's own view
    /// keeps its size.
    pub(crate) fn set_size(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        if !self.generic {
            return None;
        }
        let size = CGSize {
            width: f64::from(width.max(1)),
            height: f64::from(height.max(1)),
        };
        // SAFETY: the view is ours and alive.
        unsafe {
            let _: () = msg_send![&*self.view, setFrameSize: size];
        }
        self.take_resize();
        Some(self.size)
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        if MainThreadMarker::new().is_some() {
            // SAFETY: the view is ours; AppKit is called on the main thread.
            unsafe {
                let _: () = msg_send![&*self.view, removeFromSuperview];
            }
        } else {
            // Views may not be touched off the main thread; it leaks.
            let view = unsafe { std::ptr::read(&self.view) };
            std::mem::forget(view);
        }
    }
}

/// The unit's own view, from the bundle it names.
unsafe fn cocoa_view(unit: UnitRef) -> Option<Retained<AnyObject>> {
    let mut size = 0u32;
    // SAFETY: the out pointer is valid.
    let status = unsafe {
        AudioUnitGetPropertyInfo(
            unit.0.cast(),
            kAudioUnitProperty_CocoaUI,
            kAudioUnitScope_Global,
            0,
            &mut size,
            std::ptr::null_mut(),
        )
    };
    let ptr = std::mem::size_of::<*mut c_void>();
    if status != 0 || (size as usize) < 2 * ptr {
        return None;
    }
    // A bundle URL, then one or more class names.
    let mut info = vec![std::ptr::null_mut::<c_void>(); size as usize / ptr];
    let status = unsafe {
        AudioUnitGetProperty(
            unit.0 as AudioUnit,
            kAudioUnitProperty_CocoaUI,
            kAudioUnitScope_Global,
            0,
            NonNull::new(info.as_mut_ptr().cast())?,
            NonNull::from(&mut size),
        )
    };
    if status != 0 {
        return None;
    }
    // The host owns the URL and names: CF objects bridged to NSURL and
    // NSString, released as they drop.
    let owned: Vec<Retained<AnyObject>> = info
        .iter()
        .take(size as usize / ptr)
        .filter_map(|p| unsafe { Retained::from_raw(p.cast::<AnyObject>()) })
        .collect();
    let (url, names) = owned.split_first()?;
    let bundle: Option<Retained<AnyObject>> =
        unsafe { msg_send![AnyClass::get(c"NSBundle")?, bundleWithURL: &**url] };
    let bundle = bundle?;
    for name in names {
        let class: *const AnyClass = unsafe { msg_send![&*bundle, classNamed: &**name] };
        let Some(class) = (unsafe { class.as_ref() }) else {
            continue;
        };
        let factory: Option<Retained<AnyObject>> = unsafe { msg_send![class, new] };
        let Some(factory) = factory else { continue };
        let sel = sel!(uiViewForAudioUnit:withSize:);
        let responds: Bool = unsafe { msg_send![&*factory, respondsToSelector: sel] };
        if !responds.as_bool() {
            continue;
        }
        if let Some(view) = unsafe { ui_view_for(&factory, unit) } {
            return Some(view);
        }
    }
    None
}

/// Apple's view of the unit's parameters.
unsafe fn generic_view(unit: UnitRef) -> Result<Retained<AnyObject>, AuError> {
    let class = AnyClass::get(c"AUGenericView")
        .ok_or_else(|| AuError::Other("the generic Audio Unit view is missing".into()))?;
    // SAFETY: AUGenericView's designated initializer for a live unit.
    let view = unsafe { init_with_unit(class, unit) };
    let view = view.ok_or_else(|| AuError::Other("the generic view could not be made".into()))?;
    unsafe {
        let _: () = msg_send![&*view, setShowsExpertParameters: Bool::YES];
    }
    Ok(view)
}
