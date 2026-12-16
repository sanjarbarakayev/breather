//! The window's macOS appearance, kept in step with Breather's own light or dark choice.

use gpui_kit::Window;
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
};

/// Matches the window's macOS appearance to the app's light or dark choice, so the traffic
/// lights are drawn for the colours actually on screen; `None` follows the system.
pub fn set(window: &Window, dark: Option<bool>) {
    let Some(ns) = crate::menubar::app_window::ns_window(window) else {
        return;
    };
    // SAFETY: the names are AppKit's constant appearance names.
    let appearance = dark.and_then(|dark| unsafe {
        NSAppearance::appearanceNamed(if dark {
            NSAppearanceNameDarkAqua
        } else {
            NSAppearanceNameAqua
        })
    });
    ns.setAppearance(appearance.as_deref());
}
