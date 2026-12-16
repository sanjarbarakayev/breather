//! The contract a feature module implements so the shell can host it.

use gpui_kit::{AnyElement, App, Context, Subscription, Window};

use crate::shell::Shell;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Normal,
    Good,
    Warn,
    Danger,
    Muted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderIcon {
    /// A short glyph, such as one letter.
    Text(&'static str),
    /// Inline SVG drawn in the text colour (`currentColor`).
    Svg(&'static [u8]),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderEntry {
    pub id: &'static str,
    pub label: &'static str,
    /// Shown in the icon rail and beside the label.
    pub icon: FolderIcon,
    pub badge: Option<u32>,
    /// `Warn` for a count that waits on the user; `Normal` for a plain count.
    pub badge_tone: Tone,
    /// A status dot on the icon, for a folder whose state matters at a glance.
    pub status: Option<Tone>,
    pub footer: Option<String>,
    /// A short figure on the right of the folder name, such as `13.4 GB`; it replaces the
    /// plain count badge.
    pub value: Option<String>,
    pub pinned_bottom: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListRow {
    /// Opaque to the shell; the module decodes it in `detail`.
    pub key: String,
    pub section: Option<&'static str>,
    pub title: String,
    pub subtitle: String,
    pub trailing: String,
    pub tone: Tone,
    /// Title in muted text too, for a row already dealt with.
    pub muted: bool,
}

pub struct Command {
    pub label: String,
    /// English alias so the palette matches the command by either name.
    pub alias: String,
    /// The row the shell shows before `run`, for a command whose prompt sits on that page.
    pub row: Option<String>,
    pub run: Box<dyn Fn(&mut App)>,
}

pub trait Module {
    fn folder(&self) -> FolderEntry;
    fn rows(&self) -> Vec<ListRow>;
    fn detail(&self, row: &str, window: &mut Window, cx: &mut App) -> AnyElement;
    fn commands(&self) -> Vec<Command>;

    /// Called once on the first frame: a module whose data changes on its own
    /// observes its entity here and calls `Shell::module_changed`.
    fn subscribe(&self, _cx: &mut Context<Shell>) -> Option<Subscription> {
        None
    }

    /// The folder became selected in a shown window (`true`), or stopped being either.
    fn shown(&self, _on: bool, _cx: &mut App) {}

    /// The selection moved to `row`: a click, the arrows, the palette or a page link.
    fn row_selected(&self, _row: &str, _cx: &mut App) {}

    /// The row to move the selection to after the module's data changed, when the
    /// selected row is now listed under another key. Consumed once per change.
    fn follow_row(&self, _selected: &str) -> Option<String> {
        None
    }

    /// The row that is the folder's overview page, shown when nothing else is selected.
    /// Its rows appear there as cards; other pages get a link back to it.
    fn overview_key(&self) -> Option<&'static str> {
        None
    }
}
