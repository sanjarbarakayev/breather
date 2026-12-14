//! The three-pane shell: folders, rows, detail. Knows nothing about what a module shows.

mod detail;
mod folders;
mod list;
#[cfg(test)]
mod tests;

use gpui_kit::{
    component::{Theme, resizable::*},
    prelude::*,
    *,
};

use crate::module::{FolderEntry, ListRow, Module};
use crate::palette::{self, Entry, Palette, PaletteItem, Target};

const CONTEXT: &str = "BreatherShell";
const FOLDER_KEYS: [&str; 9] = [
    "cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7", "cmd-8", "cmd-9",
];
const RECENT_KEEP: usize = 10;
const COLLAPSE_BELOW: Pixels = px(900.0);

#[derive(Clone, PartialEq, Action)]
#[action(namespace = breather_shell, no_json)]
pub struct SelectFolder(pub usize);

/// Selects a row of the current folder by key, from a link on a detail page.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = breather_shell, no_json)]
pub struct SelectRow(pub String);

actions!(breather_shell, [NextRow, PrevRow, Dismiss, OpenPalette]);

/// Registers the shell's key bindings; call once at startup.
pub fn init(cx: &mut App) {
    let mut bindings = vec![
        KeyBinding::new("down", NextRow, Some(CONTEXT)),
        KeyBinding::new("up", PrevRow, Some(CONTEXT)),
        KeyBinding::new("escape", Dismiss, Some(CONTEXT)),
        KeyBinding::new("cmd-k", OpenPalette, Some(CONTEXT)),
    ];
    for (ix, keys) in FOLDER_KEYS.into_iter().enumerate() {
        bindings.push(KeyBinding::new(keys, SelectFolder(ix), Some(CONTEXT)));
    }
    cx.bind_keys(bindings);
    palette::init(cx);
}

pub struct Shell {
    modules: Vec<Box<dyn Module>>,
    /// Index in display order (see `folders()`).
    folder: usize,
    /// Kept by key so it survives row refreshes; resolved in `selected_row`.
    row: Option<String>,
    overlay: Option<AnyView>,
    /// Keys of the last palette items run, newest first; not persisted.
    recent: Vec<String>,
    focus: Option<FocusHandle>,
    /// False while the window is hidden, minimised or covered: module changes then skip the
    /// redraw, and `stale` asks for one when it is shown again.
    visible: bool,
    stale: bool,
    _appearance: Option<Subscription>,
    _visibility: Option<Subscription>,
    _modules: Vec<Subscription>,
}

impl Shell {
    pub fn new(modules: Vec<Box<dyn Module>>) -> Self {
        Self {
            modules,
            folder: 0,
            row: None,
            overlay: None,
            recent: Vec::new(),
            focus: None,
            visible: true,
            stale: false,
            _appearance: None,
            _visibility: None,
            _modules: Vec::new(),
        }
    }

    /// Folders in display order with their module index: pinned-bottom last, otherwise as registered.
    fn folders(&self) -> Vec<(usize, FolderEntry)> {
        let all = self.modules.iter().map(|m| m.folder()).enumerate();
        let (bottom, top): (Vec<_>, Vec<_>) = all.partition(|(_, f)| f.pinned_bottom);
        top.into_iter().chain(bottom).collect()
    }

    fn current_module(&self) -> Option<&dyn Module> {
        let (module_ix, _) = self.folders().into_iter().nth(self.folder)?;
        self.modules.get(module_ix).map(|m| m.as_ref())
    }

    fn current_rows(&self) -> Vec<ListRow> {
        self.current_module().map(|m| m.rows()).unwrap_or_default()
    }

    pub fn selected_folder(&self) -> usize {
        self.folder
    }

    pub fn selected_folder_id(&self) -> Option<&'static str> {
        self.folders().get(self.folder).map(|(_, f)| f.id)
    }

    /// The selected row key, or the first row when the remembered key is gone.
    pub fn selected_row(&self) -> Option<String> {
        let rows = self.current_rows();
        self.row
            .as_ref()
            .filter(|k| rows.iter().any(|r| &r.key == *k))
            .or_else(|| rows.first().map(|r| &r.key))
            .cloned()
    }

    pub fn has_overlay(&self) -> bool {
        self.overlay.is_some()
    }

    pub fn open_overlay(&mut self, view: AnyView, cx: &mut Context<Self>) {
        self.overlay = Some(view);
        cx.notify();
    }

    /// Closes the overlay, as Esc does, and gives focus back to the shell.
    pub(crate) fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.take().is_some() {
            if let Some(focus) = &self.focus {
                window.focus(focus, cx);
            }
            cx.notify();
        }
    }

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            return;
        }
        let entries = self.palette_entries();
        let recent = self.recent.clone();
        let shell = cx.entity().downgrade();
        let view = cx.new(|cx| Palette::new(shell, entries, recent, window, cx));
        self.open_overlay(view.into(), cx);
    }

    /// Folders, the current module's rows, and every module's commands.
    fn palette_entries(&self) -> Vec<Entry> {
        let folders = self.folders();
        let display_of = |module_ix: usize| folders.iter().position(|(m, _)| *m == module_ix);
        let mut entries: Vec<Entry> = Vec::new();
        for (at, (_, folder)) in folders.iter().enumerate() {
            entries.push(Entry {
                item: PaletteItem {
                    key: format!("folder:{}", folder.id),
                    label: folder.label.to_string(),
                    alias: folder.id.to_string(),
                },
                target: Target::Folder(at),
            });
        }
        for row in self.current_rows() {
            entries.push(Entry {
                item: PaletteItem {
                    key: format!("row:{}:{}", self.folder, row.key),
                    label: row.title,
                    alias: row.subtitle,
                },
                target: Target::Row {
                    folder: self.folder,
                    key: row.key,
                },
            });
        }
        for (module_ix, module) in self.modules.iter().enumerate() {
            let Some(folder) = display_of(module_ix) else {
                continue;
            };
            for command in module.commands() {
                entries.push(Entry {
                    item: PaletteItem {
                        key: format!("cmd:{module_ix}:{}", command.label),
                        label: command.label,
                        alias: command.alias,
                    },
                    target: Target::Command {
                        folder,
                        row: command.row,
                        run: command.run,
                    },
                });
            }
        }
        entries
    }

    /// Closes the palette, remembers the run item and moves to its folder and row.
    pub(crate) fn finish_palette(
        &mut self,
        key: String,
        folder: usize,
        row: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.overlay = None;
        self.recent.retain(|k| *k != key);
        self.recent.insert(0, key);
        self.recent.truncate(RECENT_KEEP);
        self.select_folder(folder, cx);
        if let Some(row) = row {
            self.set_row(row, cx);
        }
        if let Some(focus) = &self.focus {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    /// A module's data changed: keep the selection on the same thing, then redraw.
    pub fn module_changed(&mut self, cx: &mut Context<Self>) {
        // The stored key, not the resolved one: a key that no longer exists must be seen.
        if let Some(current) = self.row.clone() {
            let moved = self.current_module().and_then(|m| m.follow_row(&current));
            if moved.is_some() {
                self.row = moved;
            }
        }
        if self.visible {
            cx.notify();
        } else {
            self.stale = true;
        }
    }

    fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        let was = std::mem::replace(&mut self.visible, visible);
        if was != visible {
            self.tell_shown(visible, cx);
        }
        if visible && std::mem::take(&mut self.stale) {
            cx.notify();
        }
    }

    /// Tells the selected folder's module it is now in view, or no longer.
    fn tell_shown(&self, on: bool, cx: &mut Context<Self>) {
        if let Some(module) = self.current_module() {
            module.shown(on, cx);
        }
    }

    fn select_folder(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.modules.len() && ix != self.folder {
            if self.visible {
                self.tell_shown(false, cx);
            }
            self.folder = ix;
            self.row = None;
            if self.visible {
                self.tell_shown(true, cx);
            }
        }
        cx.notify();
    }

    /// Selects the folder with `folder_id`; false when no such folder is registered.
    pub fn show_folder(&mut self, folder_id: &str, cx: &mut Context<Self>) -> bool {
        let Some(at) = self.folders().iter().position(|(_, f)| f.id == folder_id) else {
            return false;
        };
        self.select_folder(at, cx);
        true
    }

    /// Shows `key` in the folder with `folder_id`; false when no such folder is registered.
    pub fn show_row(&mut self, folder_id: &str, key: String, cx: &mut Context<Self>) -> bool {
        let Some(at) = self.folders().iter().position(|(_, f)| f.id == folder_id) else {
            return false;
        };
        self.select_folder(at, cx);
        self.set_row(key, cx);
        cx.notify();
        true
    }

    fn select_row(&mut self, key: String, cx: &mut Context<Self>) {
        self.set_row(key, cx);
        cx.notify();
    }

    /// Every selection change goes through here so the module hears of it.
    fn set_row(&mut self, key: String, cx: &mut Context<Self>) {
        if let Some(module) = self.current_module() {
            module.row_selected(&key, cx);
        }
        self.row = Some(key);
    }

    fn step_row(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = self.current_rows();
        let Some(current) = self.selected_row() else {
            return;
        };
        let at = rows.iter().position(|r| r.key == current).unwrap_or(0);
        let next = at.saturating_add_signed(delta).min(rows.len() - 1);
        self.set_row(rows[next].key.clone(), cx);
        cx.notify();
    }

    /// Creates the focus handle and the appearance follow on the first frame.
    fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) -> FocusHandle {
        if self._appearance.is_none() {
            Theme::sync_system_appearance(Some(window), cx);
            self._appearance = Some(window.observe_window_appearance(|window, cx| {
                Theme::sync_system_appearance(Some(window), cx);
            }));
            self.visible = window.is_visible();
            self._visibility = Some(
                cx.observe_window_visibility(window, |shell, visibility, _, cx| {
                    shell.set_visible(visibility.is_visible(), cx)
                }),
            );
            self._modules = self
                .modules
                .iter()
                .filter_map(|m| m.subscribe(cx))
                .collect();
            if self.visible {
                self.tell_shown(true, cx);
            }
        }
        let handle = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        if self.overlay.is_none() && window.focused(cx).is_none() {
            window.focus(&handle, cx);
        }
        handle
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.attach(window, cx);
        let collapsed = window.viewport_size().width < COLLAPSE_BELOW;
        // One folder needs no names to choose between: an icon rail until a second registers.
        let rail = collapsed || self.modules.len() < 2;
        let folder_entries: Vec<FolderEntry> = self.folders().into_iter().map(|(_, f)| f).collect();
        let rows = self.current_rows();
        let selected = self.selected_row();
        let c = crate::theme::colors(cx);
        let (bg, fg) = (c.bg, c.text);

        let body = if folder_entries.is_empty() {
            detail::empty(cx)
        } else {
            let folder_pane = folders::render(&folder_entries, self.folder, rail, cx);
            let list_pane = list::render(&rows, selected.as_deref(), cx);
            let detail_pane =
                detail::render(self.current_module(), selected.as_deref(), window, cx);
            if rail {
                div()
                    .size_full()
                    .flex()
                    .child(div().w(folders::ICON_WIDTH).h_full().child(folder_pane))
                    .child(
                        div().flex_1().min_w_0().child(
                            h_resizable(if collapsed {
                                "shell-narrow"
                            } else {
                                "shell-rail"
                            })
                            .child(resizable_panel().size(list::WIDTH).child(list_pane))
                            .child(resizable_panel().child(detail_pane)),
                        ),
                    )
                    .into_any_element()
            } else {
                h_resizable("shell-wide")
                    .child(
                        resizable_panel()
                            .size(folders::WIDE_WIDTH)
                            .size_range(px(160.0)..px(320.0))
                            .child(folder_pane),
                    )
                    .child(
                        resizable_panel()
                            .size(list::WIDTH)
                            .size_range(px(220.0)..px(480.0))
                            .child(list_pane),
                    )
                    .child(resizable_panel().child(detail_pane))
                    .into_any_element()
            }
        };

        div()
            .id("breather-shell")
            .key_context(CONTEXT)
            .track_focus(&focus)
            .size_full()
            .relative()
            .bg(bg)
            .text_color(fg)
            .on_action(cx.listener(|this, a: &SelectFolder, _, cx| this.select_folder(a.0, cx)))
            .on_action(cx.listener(|this, a: &SelectRow, _, cx| this.select_row(a.0.clone(), cx)))
            .on_action(cx.listener(|this, _: &NextRow, _, cx| this.step_row(1, cx)))
            .on_action(cx.listener(|this, _: &PrevRow, _, cx| this.step_row(-1, cx)))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.close_overlay(window, cx)))
            .on_action(
                cx.listener(|this, _: &OpenPalette, window, cx| this.open_palette(window, cx)),
            )
            .child(body)
            .children(
                self.overlay
                    .clone()
                    .map(|o| div().absolute().inset_0().child(o)),
            )
    }
}
