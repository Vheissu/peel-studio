//! Plugins' own editors, each in a window of its own.
//!
//! A plugin that can embed gets a secondary window from the toolkit and
//! draws into its view; one that cannot opens a window of its own. Each
//! window holds a handle to its plugin instance, so the editor is always
//! closed before the instance goes, and before the window holding it does.

use peel_document::Id;
use std::collections::HashMap;

use peel_host_clap::{ClapGuiSupport, ClapWindow};
use peel_session::{PluginHandle, PluginWindowEvent, Session};
use peel_ui::{ChildEvent, ChildSize, NativeView, WindowControl};

/// The size a window opens at before the plugin says its own.
const FIRST_SIZE: (f64, f64) = (480.0, 320.0);

#[derive(Default)]
pub struct PluginWindows {
    open: Vec<Entry>,
    /// Devices whose window to open (true) or close (false) next frame.
    requests: Vec<(Id, bool)>,
    /// What each plugin instance can show, asked once.
    /// Keyed by instance and plugin type, so a new instance at a freed
    /// address is never taken for another plugin.
    support: HashMap<(usize, usize), ClapGuiSupport>,
}

/// Frames a window may take to appear before giving up on it.
const WAIT_FRAMES: u32 = 60;

struct Entry {
    device: Id,
    handle: PluginHandle,
    title: String,
    state: State,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    /// The window was asked for and does not exist yet, for this many
    /// frames.
    Waiting(u32),
    Embedded {
        resizable: bool,
        scale: f64,
    },
    /// The plugin's own window.
    Floating,
}

fn support_key(handle: &PluginHandle) -> (usize, usize) {
    (
        handle.instance_key(),
        std::ptr::from_ref(handle.descriptor()) as usize,
    )
}

fn key(device: Id) -> u64 {
    device.as_u128() as u64
}

/// The size of a plugin window in toolkit units: points on macOS, where
/// CLAP and VST3 sizes are points, physical pixels elsewhere.
fn child_size(w: u32, h: u32) -> ChildSize {
    ChildSize {
        width: f64::from(w),
        height: f64::from(h),
        physical: !cfg!(target_os = "macos"),
    }
}

fn clap_window(view: NativeView) -> ClapWindow {
    match view {
        NativeView::AppKit(v) => ClapWindow::Cocoa(v),
        NativeView::Win32(h) => ClapWindow::Win32(h),
        NativeView::Xlib(id) => ClapWindow::X11(id),
    }
}

impl PluginWindows {
    pub fn is_open(&self, device: Id) -> bool {
        let wanted = self.requests.iter().rev().find(|(d, _)| *d == device);
        match wanted {
            Some((_, open)) => *open,
            None => self.open.iter().any(|e| e.device == device),
        }
    }

    /// How `handle`'s plugin can show its window, asked of it once.
    pub fn support_of(&mut self, handle: &PluginHandle) -> ClapGuiSupport {
        if self.support.len() > 256 {
            self.support.clear();
        }
        *self
            .support
            .entry(support_key(handle))
            .or_insert_with(|| handle.window_support())
    }

    /// Some window is open or on its way.
    pub fn any_open(&self) -> bool {
        !self.open.is_empty() || self.requests.iter().any(|(_, open)| *open)
    }

    /// Opens or closes `device`'s window on the next frame.
    pub fn toggle(&mut self, device: Id) {
        let open = !self.is_open(device);
        self.requests.push((device, open));
    }

    /// Keeps the windows in step with their plugins. Call once a frame.
    pub fn update(&mut self, s: &mut Session, win: &WindowControl) {
        // A window whose plugin was removed or replaced closes.
        let gone: Vec<Id> = self
            .open
            .iter()
            .filter(|e| {
                s.plugin_handle(e.device).map(PluginHandle::instance_key)
                    != Some(e.handle.instance_key())
            })
            .map(|e| e.device)
            .collect();
        for d in gone {
            self.close(d, win);
        }
        // Windows left from a workspace that went (another project).
        for k in win.child_keys() {
            if !self.open.iter().any(|e| key(e.device) == k) {
                win.close_child(k);
            }
        }
        for event in win.take_child_events() {
            match event {
                ChildEvent::CloseRequested(k) => {
                    if let Some(d) = self
                        .open
                        .iter()
                        .find(|e| key(e.device) == k)
                        .map(|e| e.device)
                    {
                        self.close(d, win);
                    } else {
                        win.close_child(k);
                    }
                }
                ChildEvent::Resized(k, w, h) => self.user_resized(k, w, h, win),
            }
        }
        for (device, event) in s.take_plugin_window_events() {
            match event {
                PluginWindowEvent::Resize(w, h) => {
                    if self
                        .open
                        .iter()
                        .any(|e| e.device == device && matches!(e.state, State::Embedded { .. }))
                    {
                        win.resize_child(key(device), child_size(w, h));
                    }
                }
                PluginWindowEvent::Closed => {
                    // The plugin already closed its editor.
                    self.open.retain(|e| e.device != device);
                    win.close_child(key(device));
                }
            }
        }
        for (device, open) in std::mem::take(&mut self.requests) {
            if open {
                self.open_window(device, s, win);
            } else {
                self.close(device, win);
            }
        }
        // Windows created since the last frame get their editor.
        for i in (0..self.open.len()).rev() {
            let State::Waiting(frames) = self.open[i].state else {
                continue;
            };
            let device = self.open[i].device;
            let Some((view, scale)) = win.child_view(key(device)) else {
                if frames >= WAIT_FRAMES {
                    // The window never came, or is of a kind no plugin
                    // can use.
                    let title = self.open[i].title.clone();
                    s.notify(format!("Could not open a window for {title} here"), true);
                    self.open.remove(i);
                    win.close_child(key(device));
                } else {
                    self.open[i].state = State::Waiting(frames + 1);
                }
                continue;
            };
            let e = &mut self.open[i];
            match e
                .handle
                .open_window(Some(clap_window(view)), scale, &e.title)
            {
                Ok(size) => {
                    log::info!(
                        "opened the window of {}: {} x {}{}",
                        e.title,
                        size.width,
                        size.height,
                        if size.resizable { ", resizable" } else { "" }
                    );
                    win.resize_child(key(device), child_size(size.width, size.height));
                    win.set_child_resizable(key(device), size.resizable);
                    win.show_child(key(device));
                    e.state = State::Embedded {
                        resizable: size.resizable,
                        scale,
                    };
                }
                Err(err) => {
                    s.notify(
                        format!("Could not open the window of {}: {err}", e.title),
                        true,
                    );
                    // What it can show may be known now (a VST3 plugin
                    // without an editor).
                    let k = support_key(&e.handle);
                    self.support.remove(&k);
                    self.open.remove(i);
                    win.close_child(key(device));
                }
            }
        }
    }

    fn open_window(&mut self, device: Id, s: &mut Session, win: &WindowControl) {
        if self.open.iter().any(|e| e.device == device) {
            win.show_child(key(device));
            return;
        }
        let Some(handle) = s.plugin_handle(device).cloned() else {
            s.notify("The plugin is not loaded, so it has no window", true);
            return;
        };
        let title = handle.name().to_string();
        let support = self.support_of(&handle);
        if support.embedded {
            win.open_child(
                key(device),
                &title,
                ChildSize {
                    width: FIRST_SIZE.0,
                    height: FIRST_SIZE.1,
                    physical: false,
                },
                false,
            );
            self.open.push(Entry {
                device,
                handle,
                title,
                state: State::Waiting(0),
            });
        } else if support.floating {
            match handle.open_window(None, 1.0, &title) {
                Ok(_) => self.open.push(Entry {
                    device,
                    handle,
                    title,
                    state: State::Floating,
                }),
                Err(err) => s.notify(format!("Could not open the window of {title}: {err}"), true),
            }
        } else {
            s.notify(format!("{title} has no window of its own"), false);
        }
    }

    /// The user resized an embedded window: the plugin takes what it can,
    /// and the window follows what it took.
    fn user_resized(&mut self, k: u64, w: u32, h: u32, win: &WindowControl) {
        let Some(e) = self.open.iter().find(|e| key(e.device) == k) else {
            return;
        };
        let State::Embedded { resizable, scale } = e.state else {
            return;
        };
        // Plugin sizes are points on macOS.
        let (pw, ph) = if cfg!(target_os = "macos") {
            (
                (f64::from(w) / scale).round() as u32,
                (f64::from(h) / scale).round() as u32,
            )
        } else {
            (w, h)
        };
        let took = if resizable {
            e.handle.set_window_size(pw, ph)
        } else {
            None
        };
        match took.or_else(|| e.handle.window_size()) {
            Some((tw, th)) if tw.abs_diff(pw) > 1 || th.abs_diff(ph) > 1 => {
                win.resize_child(k, child_size(tw, th));
            }
            _ => {}
        }
    }

    /// Closes `device`'s window: the editor first, then the window.
    fn close(&mut self, device: Id, win: &WindowControl) {
        // Dropping the entry closes the editor.
        self.open.retain(|e| e.device != device);
        win.close_child(key(device));
    }

    /// Closes every editor, for quitting.
    pub fn close_all(&mut self) {
        self.open.clear();
        self.requests.clear();
    }
}

impl Drop for Entry {
    // However the entry goes, the editor closes before its window and its
    // plugin can.
    fn drop(&mut self) {
        self.handle.close_window();
    }
}

/// The button that opens and closes a plugin device's window, at the right
/// of a device header row. Says so when the plugin has no window.
pub fn header_button(
    ui: &mut peel_ui::Ui,
    top: &mut peel_ui::Rect,
    device: Id,
    s: &Session,
    windows: &mut PluginWindows,
) {
    let t = ui.theme.clone();
    let Some(handle) = s.plugin_handle(device) else {
        return;
    };
    if !windows.support_of(handle).any() {
        let vst3_here = cfg!(any(target_os = "macos", windows));
        ui.text(
            top.cut_right(260.0),
            if matches!(handle, PluginHandle::Vst3(_)) && !vst3_here {
                "VST3 windows are not supported on Linux yet"
            } else {
                "This plugin has no window"
            },
            t.caption,
            t.text_faint,
            peel_ui::Align::End,
        );
        return;
    }
    let open = windows.is_open(device);
    let label = if open { "Close window" } else { "Open window" };
    let w = ui.measure(label, t.label).x + 24.0;
    let mut r = top.cut_right(w);
    r = r.with_h(24.0);
    let resp = ui.button(peel_ui::Id::new(("plugin-window", device)), r, label);
    ui.tooltip(&resp, "The plugin's own editor, in a window of its own");
    if resp.clicked {
        windows.toggle(device);
        ui.request_repaint();
    }
    top.cut_right(8.0);
}

/// The compact form of [`header_button`] for a narrow header: an icon,
/// lit while the window is open. Draws nothing when the plugin has no
/// window.
pub fn header_icon(
    ui: &mut peel_ui::Ui,
    row: &mut peel_ui::Rect,
    device: Id,
    s: &Session,
    windows: &mut PluginWindows,
) {
    if !s
        .plugin_handle(device)
        .is_some_and(|h| windows.support_of(h).any())
    {
        return;
    }
    let open = windows.is_open(device);
    let resp = ui.icon_button(
        peel_ui::Id::new(("plugin-window-icon", device)),
        row.cut_right(26.0),
        peel_ui::icons::LAYOUT,
        open,
        None,
    );
    ui.tooltip(
        &resp,
        if open {
            "Close the plugin's window"
        } else {
            "Open the plugin's window"
        },
    );
    if resp.clicked {
        windows.toggle(device);
        ui.request_repaint();
    }
    row.cut_right(4.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_without_a_loaded_plugin_opens_no_window_and_says_why() {
        let mut s = Session::new_silent(peel_document::Project::empty("w"));
        let win = WindowControl::headless();
        let mut windows = PluginWindows::default();
        let device = Id::new();
        windows.toggle(device);
        assert!(windows.is_open(device), "asked for");
        windows.update(&mut s, &win);
        assert!(!windows.is_open(device));
        assert!(win.child_keys().is_empty());
        let notice = s.notice().expect("a notice");
        assert!(notice.text.contains("not loaded"), "{}", notice.text);
        // Asking twice in one frame cancels out.
        windows.toggle(device);
        windows.toggle(device);
        assert!(!windows.is_open(device));
    }
}
