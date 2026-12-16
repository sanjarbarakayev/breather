//! What the user chose in the Settings window, kept as `key=value` lines in
//! `~/Library/Application Support/Breather/settings`. Unknown keys and bad values fall back to the
//! defaults, so an older or hand-edited file never stops the app.

use std::{
    io,
    path::{Path, PathBuf},
};

use gpui_kit::{App, Global};

/// The glass range the slider offers. macOS's material already dims the desktop; below 70%
/// of tint on top, text still fails contrast over a white window behind Breather (theme tests).
pub const GLASS_MIN: u8 = 80;
pub const GLASS_MAX: u8 = 95;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Light,
    Dark,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    English,
    Uzbek,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// How much the window tint covers the desktop, in percent.
    pub glass: u8,
    pub mode: Mode,
    pub language: Language,
    pub sidebar_collapsed: bool,
    pub notify_red: bool,
    pub notify_failed: bool,
    pub notify_disk: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            glass: 80,
            mode: Mode::System,
            language: Language::English,
            sidebar_collapsed: false,
            notify_red: true,
            notify_failed: true,
            notify_disk: true,
        }
    }
}

impl Global for Settings {}

impl Settings {
    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim(), value.trim());
            let flag = match value {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            };
            match key {
                "glass" => {
                    if let Ok(n) = value.parse::<u8>() {
                        s.glass = n.clamp(GLASS_MIN, GLASS_MAX);
                    }
                }
                "mode" => {
                    s.mode = match value {
                        "light" => Mode::Light,
                        "dark" => Mode::Dark,
                        _ => Mode::System,
                    }
                }
                "language" => {
                    s.language = match value {
                        "uz" => Language::Uzbek,
                        _ => Language::English,
                    }
                }
                "sidebar_collapsed" => s.sidebar_collapsed = flag.unwrap_or(s.sidebar_collapsed),
                "notify_red" => s.notify_red = flag.unwrap_or(s.notify_red),
                "notify_failed" => s.notify_failed = flag.unwrap_or(s.notify_failed),
                "notify_disk" => s.notify_disk = flag.unwrap_or(s.notify_disk),
                _ => {}
            }
        }
        s
    }

    pub fn format(&self) -> String {
        let mode = match self.mode {
            Mode::Light => "light",
            Mode::Dark => "dark",
            Mode::System => "system",
        };
        let language = match self.language {
            Language::Uzbek => "uz",
            Language::English => "en",
        };
        format!(
            "glass={}\nmode={mode}\nlanguage={language}\nsidebar_collapsed={}\nnotify_red={}\n\
             notify_failed={}\nnotify_disk={}\n",
            self.glass,
            self.sidebar_collapsed,
            self.notify_red,
            self.notify_failed,
            self.notify_disk,
        )
    }
}

/// Loads the saved choices for this launch; call once after `gpui_kit::init`.
pub fn init(cx: &mut App) {
    let s = path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| Settings::parse(&t))
        .unwrap_or_default();
    crate::strings::set_language(s.language);
    cx.set_global(s);
}

/// The choices in use; the defaults before `init` (unit tests).
pub fn get(cx: &App) -> Settings {
    cx.try_global::<Settings>().cloned().unwrap_or_default()
}

/// Changes, saves and redraws; nothing when the change changes nothing.
pub fn update(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    if preview(cx, change) {
        save(cx);
    }
}

/// Changes and redraws without saving, for a slider mid-drag; true when anything changed.
pub fn preview(cx: &mut App, change: impl FnOnce(&mut Settings)) -> bool {
    let was = get(cx);
    let mut s = was.clone();
    change(&mut s);
    s.glass = s.glass.clamp(GLASS_MIN, GLASS_MAX);
    if s == was {
        return false;
    }
    crate::strings::set_language(s.language);
    cx.set_global(s);
    cx.refresh_windows();
    true
}

/// Saves the choices in use. A failed save only costs persistence.
pub fn save(cx: &App) {
    if let Some(p) = path()
        && let Err(e) = save_to(&p, &get(cx))
    {
        eprintln!("breather-app: cannot save settings to {}: {e}", p.display());
    }
}

fn path() -> Option<PathBuf> {
    // Unit tests change settings too; they must not touch the real saved file.
    if cfg!(test) {
        return None;
    }
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/Breather/settings"))
}

pub fn save_to(path: &Path, s: &Settings) -> io::Result<()> {
    write_atomic(path, &s.format())
}

/// Writes a sibling `.tmp` file and renames it over `path`, so a crash never leaves half a file.
pub fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let written = (|| {
        let mut file = std::fs::File::create(&tmp)?;
        io::Write::write_all(&mut file, text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_replaces_the_file_and_leaves_no_temp_behind() {
        let dir = std::env::temp_dir().join(format!("breather-settings-{}", std::process::id()));
        let path = dir.join("settings");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "glass=95\n").unwrap();
        let s = Settings {
            glass: 85,
            ..Settings::default()
        };
        save_to(&path, &s).unwrap();
        let back = Settings::parse(&std::fs::read_to_string(&path).unwrap());
        assert_eq!(back.glass, 85);
        assert!(!dir.join("settings.tmp").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_save_leaves_no_temp_behind() {
        let dir =
            std::env::temp_dir().join(format!("breather-settings-fail-{}", std::process::id()));
        // A directory where the file should be: the rename fails.
        let path = dir.join("settings");
        std::fs::create_dir_all(path.join("blocker")).unwrap();
        assert!(write_atomic(&path, "glass=85\n").is_err());
        assert!(!dir.join("settings.tmp").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_saved_file_reads_back_the_same() {
        let s = Settings {
            glass: 90,
            mode: Mode::Dark,
            language: Language::Uzbek,
            sidebar_collapsed: true,
            notify_red: false,
            notify_failed: false,
            notify_disk: true,
        };
        assert_eq!(Settings::parse(&s.format()), s);
    }

    #[test]
    fn bad_or_missing_lines_keep_the_defaults() {
        let s = Settings::parse("glass=lots\nmode=purple\nnonsense\nnotify_red=maybe\n");
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn glass_stays_in_its_range() {
        assert_eq!(Settings::parse("glass=10").glass, GLASS_MIN);
        assert_eq!(Settings::parse("glass=100").glass, GLASS_MAX);
    }
}
