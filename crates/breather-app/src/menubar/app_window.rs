//! Hide and show the main window and move the Dock icon with it.

use gpui_kit::{App, Window};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSView, NSWindow};
use objc2_foundation::MainThreadMarker;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

pub(crate) fn ns_window(window: &Window) -> Option<objc2::rc::Retained<NSWindow>> {
    // The inherent `Window::window_handle` is GPUI's own, so name the trait.
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(h) = handle.as_raw() else {
        return None;
    };
    // SAFETY: the handle is the window's live NSView, read on the main thread.
    let view: &NSView = unsafe { h.ns_view.cast::<NSView>().as_ref() };
    view.window()
}

fn policy(policy: NSApplicationActivationPolicy) {
    if let Some(mtm) = MainThreadMarker::new() {
        NSApplication::sharedApplication(mtm).setActivationPolicy(policy);
    }
}

/// Closing the window keeps the app: order it out and drop the Dock icon.
pub fn hide(window: &Window) {
    if let Some(w) = ns_window(window) {
        w.orderOut(None);
    }
    policy(NSApplicationActivationPolicy::Accessory);
}

pub fn show(window: &Window, cx: &App) {
    policy(NSApplicationActivationPolicy::Regular);
    if let Some(w) = ns_window(window) {
        w.makeKeyAndOrderFront(None);
    }
    cx.activate(true);
}
