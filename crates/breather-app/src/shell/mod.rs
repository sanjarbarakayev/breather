//! The shell: folders and the selected page. A folder opens on its overview, where its rows
//! show as cards. Knows nothing about what a module shows.

pub mod cards;
mod detail;
mod folders;
#[cfg(test)]
mod tests;

use gpui_kit::{prelude::*, *};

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

actions!(
    breather_shell,
    [NextRow, PrevRow, Dismiss, OpenPalette, ToggleSidebar]
);

/// Registers the shell's key bindings; call once at startup.
/// The strip along the window's top that moves the window: the title bar is transparent and
/// the traffic lights sit inside the folder panel, so nothing else drags it.
const DRAG_H: f32 = 30.0;

/// A transparent title bar with the traffic lights inside the folder panel's top corner.
pub fn titlebar(title: &'static str) -> TitlebarOptions {
    TitlebarOptions {
        title: Some(title.into()),
        appears_transparent: true,
        traffic_light_position: Some(point(px(22.0), px(22.0))),
    }
}

pub fn init(cx: &mut App) {
    let mut bindings = vec![
        KeyBinding::new("down", NextRow, Some(CONTEXT)),
        KeyBinding::new("up", PrevRow, Some(CONTEXT)),
        KeyBinding::new("escape", Dismiss, Some(CONTEXT)),
        KeyBinding::new("cmd-k", OpenPalette, Some(CONTEXT)),
        KeyBinding::new("cmd-\\", ToggleSidebar, Some(CONTEXT)),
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

    fn overview_key(&self) -> Option<&'static str> {
        self.current_module().and_then(|m| m.overview_key())
    }

    /// The selected row key; when the remembered key is gone, the overview page, else the
    /// first row.
    pub fn selected_row(&self) -> Option<String> {
        let rows = self.current_rows();
        let overview = self.overview_key();
        self.row
            .clone()
            .filter(|k| Some(k.as_str()) == overview || rows.iter().any(|r| &r.key == k))
            .or_else(|| overview.map(str::to_string))
            .or_else(|| rows.first().map(|r| r.key.clone()))
    }

    /// Whether the folder's overview page, where its rows are drawn as cards, is shown.
    #[cfg(test)]
    pub(crate) fn overview_shown(&self) -> bool {
        self.overview_key().is_some() && self.selected_row().as_deref() == self.overview_key()
    }

    /// Esc: closes the overlay, else goes back from a row's page to the overview.
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            self.close_overlay(window, cx);
        } else if let Some(overview) = self.overview_key()
            && self.selected_row().as_deref() != Some(overview)
        {
            self.select_row(overview.to_string(), cx);
        }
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
        const KEYS: [&str; 9] = ["⌘1", "⌘2", "⌘3", "⌘4", "⌘5", "⌘6", "⌘7", "⌘8", "⌘9"];
        for (at, (_, folder)) in folders.iter().enumerate() {
            entries.push(Entry {
                item: PaletteItem {
                    key: format!("folder:{}", folder.id),
                    label: folder.label.to_string(),
                    alias: folder.id.to_string(),
                },
                target: Target::Folder(at),
                group: crate::strings::PALETTE_GO(),
                detail: folder.value.clone().unwrap_or_default(),
                icon: match folder.icon {
                    crate::module::FolderIcon::Svg(data) => data,
                    crate::module::FolderIcon::Text(_) => crate::palette::GO_ICON,
                },
                shortcut: KEYS.get(at).copied(),
            });
        }
        let here = folders.get(self.folder).map(|(_, f)| (f.label, f.icon));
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
                group: here.map_or("", |h| h.0),
                detail: row.trailing,
                icon: match here.map(|h| h.1) {
                    Some(crate::module::FolderIcon::Svg(data)) => data,
                    _ => crate::palette::GO_ICON,
                },
                shortcut: None,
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
                    group: crate::strings::PALETTE_DO(),
                    detail: String::new(),
                    icon: crate::palette::COMMAND_ICON,
                    shortcut: None,
                });
            }
        }
        entries.push(Entry {
            item: PaletteItem {
                key: "settings".to_string(),
                label: crate::strings::SETTINGS().to_string(),
                alias: "settings preferences".to_string(),
            },
            target: Target::Command {
                folder: self.folder,
                row: None,
                run: Box::new(crate::settings_window::open),
            },
            group: crate::strings::PALETTE_DO(),
            detail: crate::strings::SETTINGS_DETAIL().to_string(),
            icon: crate::palette::THEME_ICON,
            shortcut: Some("⌘,"),
        });
        // Themes switch the look, not the place: they stay on the current folder.
        for theme in crate::theme::themes::ALL {
            let id = theme.id;
            entries.push(Entry {
                item: PaletteItem {
                    key: format!("theme:{id}"),
                    label: crate::strings::THEME_ENTRY().replace("{name}", theme.label()),
                    alias: format!("theme {id}"),
                },
                target: Target::Command {
                    folder: self.folder,
                    row: None,
                    run: Box::new(move |cx| crate::theme::active::set(id, cx)),
                },
                group: crate::strings::PALETTE_THEMES(),
                detail: String::new(),
                icon: crate::palette::THEME_ICON,
                shortcut: None,
            });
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
            // macOS sends no notice for the Reduce motion switch; coming back reads it again.
            if visible {
                cx.set_reduce_motion(crate::theme::reduce_motion());
            }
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
        let Some(last) = rows.len().checked_sub(1) else {
            return;
        };
        let next = match rows.iter().position(|r| r.key == current) {
            Some(at) => at.saturating_add_signed(delta).min(last),
            // The overview is not a row: Down enters the first row, Up stays.
            None if delta > 0 => 0,
            None => return,
        };
        self.set_row(rows[next].key.clone(), cx);
        cx.notify();
    }

    /// Creates the focus handle and the appearance follow on the first frame.
    fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) -> FocusHandle {
        if self._appearance.is_none() {
            crate::theme::follow_mode(cx);
            // Only "Match system" follows a change; a fixed light or dark stays.
            self._appearance = Some(window.observe_window_appearance(|_, cx| {
                crate::theme::follow_mode(cx);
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
        let rail =
            collapsed || self.modules.len() < 2 || crate::settings::get(cx).sidebar_collapsed;
        window.set_traffic_light_position(if rail {
            folders::LIGHTS_RAIL
        } else {
            folders::LIGHTS_WIDE
        });
        let folder_entries: Vec<FolderEntry> = self.folders().into_iter().map(|(_, f)| f).collect();
        let selected = self.selected_row();
        let c = crate::theme::colors(cx);
        let (bg, fg) = (c.tint, c.text);

        let body = if folder_entries.is_empty() {
            detail::empty(cx)
        } else {
            let folder_pane = folders::render(&folder_entries, self.folder, rail, cx);
            let overview = self.overview_key();
            let back = overview.filter(|o| selected.as_deref() != Some(*o));
            let detail_pane =
                detail::render(self.current_module(), selected.as_deref(), back, window, cx);
            if rail {
                div()
                    .size_full()
                    .flex()
                    .child(div().w(folders::ICON_WIDTH).h_full().child(folder_pane))
                    .child(div().flex_1().min_w_0().h_full().child(detail_pane))
                    .into_any_element()
            } else {
                // The folder panel floats as a card; no divider or drag handle between panes.
                div()
                    .size_full()
                    .flex()
                    .child(
                        div()
                            .w(folders::WIDE_WIDTH)
                            .flex_none()
                            .h_full()
                            .child(folder_pane),
                    )
                    .child(div().flex_1().min_w_0().h_full().child(detail_pane))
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
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.dismiss(window, cx)))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(DRAG_H))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move()),
            )
            .on_action(
                cx.listener(|this, _: &OpenPalette, window, cx| this.open_palette(window, cx)),
            )
            .on_action(cx.listener(|_, _: &ToggleSidebar, _, cx| {
                crate::settings::update(cx, |s| s.sidebar_collapsed = !s.sidebar_collapsed)
            }))
            .child(body)
            .children(
                self.overlay
                    .clone()
                    .map(|o| div().absolute().inset_0().child(o)),
            )
    }
}
