//! Audio Unit editors in a plain `NSView`, on the main thread (this test
//! runs without the default harness). Apple's units only.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::run();
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::msg_send;
    use objc2::rc::{Allocated, Retained, autoreleasepool};
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use peel_dsp::Device;
    use peel_host_au::{AuDevice, MANUFACTURER_APPLE};

    /// The content view of an offscreen window, as the app gives editors
    /// (some views draw only inside a window), and the window.
    fn parent_view() -> (Retained<AnyObject>, Retained<AnyObject>) {
        let frame = CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size: CGSize {
                width: 480.0,
                height: 320.0,
            },
        };
        unsafe {
            let app = AnyClass::get(c"NSApplication").expect("AppKit");
            let _: *mut AnyObject = msg_send![app, sharedApplication];
            let class = AnyClass::get(c"NSWindow").expect("AppKit");
            let alloc: Allocated<AnyObject> = msg_send![class, alloc];
            // Titled, buffered, not deferred.
            let window: Retained<AnyObject> = msg_send![
                alloc,
                initWithContentRect: frame,
                styleMask: 1usize,
                backing: 2usize,
                defer: false
            ];
            let _: () = msg_send![&*window, setReleasedWhenClosed: false];
            let view: Retained<AnyObject> = msg_send![&*window, contentView];
            (view, window)
        }
    }

    fn subviews(view: &AnyObject) -> usize {
        unsafe {
            let list: Retained<AnyObject> = msg_send![view, subviews];
            msg_send![&*list, count]
        }
    }

    pub fn run() {
        let units = peel_host_au::list_manufacturer(MANUFACTURER_APPLE);
        for id in ["aufx/lpas/appl", "aufx/dely/appl", "aumu/dls /appl"] {
            let info = units.iter().find(|u| u.id == id).expect(id);
            autoreleasepool(|_| one(info, false));
            autoreleasepool(|_| one(info, true));
        }
        println!("editor tests: ok");
    }

    fn one(info: &peel_host_au::AuPluginInfo, generic: bool) {
        let mut d = AuDevice::load(info, 48_000.0, 512).expect("load");
        let h = d.handle();
        assert!(h.has_editor());
        assert!(h.editor_size().is_none());
        let (parent, _window) = parent_view();
        let raw = Retained::as_ptr(&parent).cast_mut().cast();
        let open = |raw| unsafe {
            if generic {
                h.open_generic_editor(raw)
            } else {
                h.open_editor(raw)
            }
        };
        let size = open(raw).expect("open");
        println!(
            "{}{}: {size:?}",
            info.name,
            if generic { " (generic)" } else { "" }
        );
        assert_eq!(size.resizable, generic);
        assert!(size.width > 10 && size.height > 10, "{size:?}");
        assert_eq!(subviews(&parent), 1);
        assert_eq!(h.editor_size(), Some((size.width, size.height)));
        let took = h.set_editor_size(size.width + 40, size.height + 30);
        if size.resizable {
            assert_eq!(took, Some((size.width + 40, size.height + 30)));
            // Back, so a reopen can be compared.
            h.set_editor_size(size.width, size.height);
        } else {
            assert_eq!(took, None);
        }

        // A change made in the editor is noticed at the next idle, once
        // the first has seen the values; one the host made (automation)
        // is not.
        assert!(!h.idle().params_changed);
        let param = h.descriptor().params[0];
        let (a, b) = if (param.max - param.default).abs() > 1e-3 {
            (param.max, param.min)
        } else {
            (param.min, param.max)
        };
        d.set_param(param.id, a);
        assert!(!h.idle().params_changed, "{}: the host's own", param.name);
        h.set_param_as_editor(param.id, b);
        assert!(h.idle().params_changed, "{}", param.name);
        assert!(!h.idle().params_changed);
        // Back to the host's value, in the editor: still an edit.
        h.set_param_as_editor(param.id, a);
        assert!(h.idle().params_changed, "{}: back", param.name);

        // Reopening replaces the editor.
        let again = open(raw).expect("reopen");
        assert_eq!((again.width, again.height), (size.width, size.height));
        assert_eq!(subviews(&parent), 1);

        h.close_editor();
        assert_eq!(subviews(&parent), 0);
        assert!(h.editor_size().is_none());
        assert_eq!(h.idle(), peel_host_au::AuIdle::default());
        drop(d);
    }
}
