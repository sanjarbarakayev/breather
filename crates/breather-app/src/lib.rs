#![recursion_limit = "256"]

// The `Action` derive and `actions!` resolve `gpui::` paths through this alias.
extern crate gpui_kit as gpui;

pub mod bench;
pub mod disk;
pub mod format;
pub mod machine;
pub mod menubar;
pub mod module;
pub mod notify;
pub mod palette;
pub mod registry;
pub mod settings;
pub mod settings_window;
pub mod shell;
pub mod strings;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
pub mod theme;
pub mod toast;
