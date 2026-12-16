//! Which theme is in use: `BREATHER_THEME`, else the saved choice, else the default.

use std::{
    io,
    path::{Path, PathBuf},
};

use gpui_kit::{App, Global};

use super::themes;

pub struct ActiveTheme(pub &'static str);

impl Global for ActiveTheme {}

/// Sets the theme for this launch; call once after `gpui_kit::init`.
pub fn init(cx: &mut App) {
    let known = |id: &String| themes::ALL.iter().any(|t| t.id == id);
    // A misspelt BREATHER_THEME must not hide the saved choice.
    let id = std::env::var("BREATHER_THEME")
        .ok()
        .filter(known)
        .or_else(|| path().and_then(|p| load_from(&p)))
        .unwrap_or_else(|| themes::DEFAULT.to_string());
    cx.set_global(ActiveTheme(themes::find(&id).id));
    if super::reduce_transparency() {
        cx.set_global(super::SolidWindow);
    }
    // `cx.reduce_motion()` is the one switch every animation reads; it starts from macOS's.
    cx.set_reduce_motion(super::reduce_motion());
}

/// The id in use; the default before `init` (unit tests).
pub fn current(cx: &App) -> &'static str {
    cx.try_global::<ActiveTheme>()
        .map_or(themes::DEFAULT, |t| t.0)
}

/// Switches, saves for the next launch and redraws. A failed save only costs persistence.
pub fn set(id: &str, cx: &mut App) {
    let id = themes::find(id).id;
    cx.set_global(ActiveTheme(id));
    if let Some(p) = path()
        && let Err(e) = save_to(&p, id)
    {
        eprintln!(
            "breather-app: cannot save the theme to {}: {e}",
            p.display()
        );
    }
    cx.refresh_windows();
}

fn path() -> Option<PathBuf> {
    // Unit tests switch themes too; they must not touch the real saved choice.
    if cfg!(test) {
        return None;
    }
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/Breather/theme"))
}

pub fn load_from(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let id = text.trim();
    (!id.is_empty()).then(|| id.to_string())
}

pub fn save_to(path: &Path, id: &str) -> io::Result<()> {
    crate::settings::write_atomic(path, id)
}
