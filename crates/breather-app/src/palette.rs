//! The command palette: ranks items by a fuzzy match on label and alias, and shows them as an overlay.

use gpui_kit::{
    component::{
        Icon,
        input::{Input, InputEvent, InputState},
    },
    prelude::*,
    *,
};

use crate::shell::Shell;
use crate::strings;

const CONTEXT: &str = "BreatherPalette";
const WIDTH: Pixels = px(600.0);
const TOP: Pixels = px(110.0);
/// Rows shown before the list scrolls.
const VISIBLE: usize = 7;
const ROW_HEIGHT: f32 = 52.0;
const BACKDROP_ALPHA: f32 = 0.55;

/// Phosphor Icons (MIT, see assets/icons/LICENSE).
const SEARCH_ICON: &[u8] = include_bytes!("../assets/icons/magnifying-glass-duotone.svg");
pub const GO_ICON: &[u8] = include_bytes!("../assets/icons/arrow-right-duotone.svg");
pub const COMMAND_ICON: &[u8] = include_bytes!("../assets/icons/lightning-duotone.svg");
pub const THEME_ICON: &[u8] = include_bytes!("../assets/icons/palette-duotone.svg");

actions!(breather_palette, [NextItem, PrevItem]);

/// Registers the palette's key bindings; call once at startup.
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("down", NextItem, Some(CONTEXT)),
        KeyBinding::new("up", PrevItem, Some(CONTEXT)),
    ]);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteItem {
    pub key: String,
    pub label: String,
    /// English name so the item matches by either language.
    pub alias: String,
}

const BASE: i32 = 1;
const CONTIGUOUS: i32 = 5;
const WORD_START: i32 = 3;

fn lower(s: &str) -> Vec<char> {
    s.chars().flat_map(char::to_lowercase).collect()
}

/// Best score of `query` as a case-insensitive subsequence of `text`: one point per matched
/// character, a bonus for each one that follows the previous match directly or starts a word.
fn score(query: &[char], text: &str) -> Option<i32> {
    let text = lower(text);
    if query.is_empty() || query.len() > text.len() {
        return None;
    }
    let starts_word = |j: usize| j == 0 || !text[j - 1].is_alphanumeric();
    // `prev[j]`: best score with the previous query character matched at text position j.
    let mut prev: Vec<Option<i32>> = vec![None; text.len()];
    for (i, q) in query.iter().enumerate() {
        let mut cur = vec![None; text.len()];
        // Best of `prev[..j - 1]`, kept as j advances.
        let mut before: Option<i32> = None;
        for j in 0..text.len() {
            if j >= 2 {
                before = before.max(prev[j - 2]);
            }
            if text[j] != *q {
                continue;
            }
            let here = BASE + if starts_word(j) { WORD_START } else { 0 };
            cur[j] = if i == 0 {
                Some(here)
            } else {
                let adjacent = j
                    .checked_sub(1)
                    .and_then(|k| prev[k])
                    .map(|s| s + CONTIGUOUS);
                adjacent.max(before).map(|s| s + here)
            };
        }
        prev = cur;
    }
    prev.into_iter().flatten().max()
}

/// Indices into `items`, best match first. An empty query lists `recent` keys, then the rest.
pub fn rank(query: &str, items: &[PaletteItem], recent: &[String]) -> Vec<usize> {
    let rank_of = |item: &PaletteItem| recent.iter().position(|k| *k == item.key);
    let query: Vec<char> = lower(query.trim());
    if query.is_empty() {
        let mut order: Vec<usize> = (0..items.len()).collect();
        order.sort_by_key(|&i| rank_of(&items[i]).unwrap_or(usize::MAX));
        return order;
    }
    let mut scored: Vec<(usize, i32)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            let best = score(&query, &item.label).max(score(&query, &item.alias))?;
            Some((i, best))
        })
        .collect();
    scored.sort_by_key(|&(i, s)| (-s, rank_of(&items[i]).unwrap_or(usize::MAX), i));
    scored.into_iter().map(|(i, _)| i).collect()
}

/// What running an entry does. Folder and row indexes are the shell's display order.
pub enum Target {
    Folder(usize),
    Row {
        folder: usize,
        key: String,
    },
    Command {
        folder: usize,
        row: Option<String>,
        run: Box<dyn Fn(&mut App)>,
    },
}

pub struct Entry {
    pub item: PaletteItem,
    pub target: Target,
    /// How the row looks: the group it sits under, a quiet second line, its icon and the
    /// key that does the same thing, if any.
    pub group: &'static str,
    pub detail: String,
    pub icon: &'static [u8],
    pub shortcut: Option<&'static str>,
}

pub struct Palette {
    shell: WeakEntity<Shell>,
    entries: Vec<Entry>,
    items: Vec<PaletteItem>,
    recent: Vec<String>,
    input: Entity<InputState>,
    ranked: Vec<usize>,
    selected: usize,
    scroll: ScrollHandle,
    _input_events: Subscription,
}

impl Palette {
    pub fn new(
        shell: WeakEntity<Shell>,
        entries: Vec<Entry>,
        recent: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(strings::PALETTE_HINT()));
        input.update(cx, |input, cx| input.focus(window, cx));
        let events =
            cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.refresh(cx),
                    InputEvent::PressEnter { .. } => this.run(this.selected, window, cx),
                    _ => {}
                },
            );
        let items: Vec<PaletteItem> = entries.iter().map(|e| e.item.clone()).collect();
        let ranked = rank("", &items, &recent);
        Self {
            shell,
            entries,
            items,
            recent,
            input,
            ranked,
            selected: 0,
            scroll: ScrollHandle::new(),
            _input_events: events,
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value();
        self.ranked = rank(&query, &self.items, &self.recent);
        self.selected = 0;
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let last = self.ranked.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(delta).min(last);
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    /// Closes the palette, moves the shell to where the entry points, then runs a command.
    fn run(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.ranked.get(at).and_then(|&i| self.entries.get(i)) else {
            return;
        };
        let (folder, row) = match &entry.target {
            Target::Folder(folder) => (*folder, None),
            Target::Row { folder, key } => (*folder, Some(key.clone())),
            Target::Command { folder, row, .. } => (*folder, row.clone()),
        };
        let key = entry.item.key.clone();
        let jumped = self.shell.update(cx, |shell, cx| {
            shell.finish_palette(key, folder, row, window, cx)
        });
        if jumped.is_ok()
            && let Target::Command { run, .. } = &entry.target
        {
            run(cx);
        }
    }
}

impl Render for Palette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = crate::theme::colors(cx);
        let kbd = |text: SharedString| {
            div()
                .min_w(px(20.0))
                .px(px(6.0))
                .py(px(2.0))
                .rounded(px(6.0))
                .bg(c.sel)
                .text_size(px(11.5))
                .flex()
                .justify_center()
                .child(crate::theme::text(text, c.text_muted))
        };
        let mut last_group = "";
        let rows =
            self.ranked
                .iter()
                .enumerate()
                .map(|(at, &i)| {
                    let entry = &self.entries[i];
                    let on = at == self.selected;
                    // A group's title goes on its first row, so each list child stays one item.
                    let header = (entry.group != last_group).then(|| {
                        div()
                            .px(px(10.0))
                            .pt(px(10.0))
                            .pb(px(6.0))
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(crate::theme::text(entry.group, c.text_muted))
                    });
                    last_group = entry.group;
                    let (box_bg, box_fg) = if on {
                        (c.accent, c.on_accent)
                    } else {
                        (c.sel, c.text)
                    };
                    div().flex().flex_col().children(header).child(
                        div()
                            .id(SharedString::from(format!("palette-item-{at}")))
                            .test_support()
                            .h(px(ROW_HEIGHT))
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .px(px(10.0))
                            .rounded(px(11.0))
                            .cursor_pointer()
                            .when(on, |d| d.bg(c.sel))
                            .on_click(
                                cx.listener(move |this, _, window, cx| this.run(at, window, cx)),
                            )
                            .child(
                                div()
                                    .size(px(32.0))
                                    .flex_none()
                                    .rounded(px(9.0))
                                    .bg(box_bg)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Icon::default()
                                            .data(entry.icon)
                                            .size(px(18.0))
                                            .text_color(box_fg),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().text_size(px(14.5)).truncate().child(
                                        crate::theme::text(entry.item.label.clone(), c.text),
                                    ))
                                    .when(!entry.detail.is_empty(), |d| {
                                        d.child(div().text_size(px(12.5)).truncate().child(
                                            crate::theme::text(entry.detail.clone(), c.text_muted),
                                        ))
                                    }),
                            )
                            .children(entry.shortcut.map(|k| kbd(k.into()))),
                    )
                })
                .collect::<Vec<_>>();
        let empty = rows.is_empty().then(|| {
            div()
                .p(px(28.0))
                .flex()
                .justify_center()
                .child(crate::theme::text(strings::PALETTE_EMPTY(), c.text_muted))
        });
        let hint = |keys: Vec<&'static str>, what: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .children(keys.into_iter().map(|k| kbd(k.into())))
                .child(
                    div()
                        .pl(px(2.0))
                        .child(crate::theme::text(what, c.text_muted)),
                )
        };
        let shell = self.shell.clone();
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .pt(TOP)
            .child(
                // Dims the page and closes the palette on a click, like Esc.
                div()
                    .id("palette-backdrop")
                    .test_support()
                    .absolute()
                    .inset_0()
                    .bg(c.bg.opacity(BACKDROP_ALPHA))
                    .on_click(move |_, window, cx| {
                        let _ = shell.update(cx, |shell, cx| shell.close_overlay(window, cx));
                    }),
            )
            .child(
                div()
                    .id("palette")
                    .key_context(CONTEXT)
                    .occlude()
                    .w(WIDTH)
                    .flex()
                    .flex_col()
                    .bg(c.sheet)
                    .border_1()
                    .border_color(c.glass_line)
                    .rounded(px(18.0))
                    .overflow_hidden()
                    .shadow_lg()
                    .on_action(cx.listener(|this, _: &NextItem, _, cx| this.step(1, cx)))
                    .on_action(cx.listener(|this, _: &PrevItem, _, cx| this.step(-1, cx)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .px(px(18.0))
                            .py(px(10.0))
                            .border_b_1()
                            .border_color(c.line)
                            .child(
                                Icon::default()
                                    .data(SEARCH_ICON)
                                    .size(px(20.0))
                                    .text_color(c.text_muted),
                            )
                            .child(
                                div().flex_1().child(
                                    Input::new(&self.input)
                                        .id("palette-input")
                                        .appearance(false)
                                        .text_color(c.text),
                                ),
                            )
                            .child(kbd("esc".into())),
                    )
                    .child(
                        div()
                            .id("palette-list")
                            .flex()
                            .flex_col()
                            .p(px(8.0))
                            .max_h(px(ROW_HEIGHT * VISIBLE as f32 + 60.0))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .children(rows)
                            .children(empty),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(18.0))
                            .px(px(18.0))
                            .py(px(10.0))
                            .border_t_1()
                            .border_color(c.line)
                            .text_size(px(12.0))
                            .child(hint(vec!["\u{2191}", "\u{2193}"], strings::PALETTE_MOVE()))
                            .child(hint(vec!["\u{21b5}"], strings::PALETTE_RUN()))
                            .child(hint(vec!["esc"], strings::PALETTE_CLOSE())),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{PaletteItem, rank};

    fn item(key: &str, label: &str, alias: &str) -> PaletteItem {
        PaletteItem {
            key: key.to_string(),
            label: label.to_string(),
            alias: alias.to_string(),
        }
    }

    #[test]
    fn alias_matches_english() {
        let items = [
            item("a", "Turn freeze on", "freeze"),
            item("b", "Stop pnpm gate", "stop pnpm gate"),
        ];
        assert_eq!(rank("stop gate", &items, &[]), vec![1]);
    }

    #[test]
    fn subsequence_match() {
        let items = [
            item("a", "Allow pnpm gate", "allow pnpm gate"),
            item("b", "Turn freeze off", "freeze"),
        ];
        assert_eq!(rank("frz", &items, &[]), vec![1]);
    }

    #[test]
    fn recent_first_on_equal_score() {
        let items = [
            item("a", "Mac", "mac"),
            item("b", "Mac", "mac"),
            item("c", "Mac", "mac"),
        ];
        let recent = vec!["c".to_string(), "b".to_string()];
        assert_eq!(rank("mac", &items, &recent), vec![2, 1, 0]);
    }

    #[test]
    fn empty_query_lists_recent_then_all() {
        let items = [
            item("a", "First", "one"),
            item("b", "Second", "two"),
            item("c", "Third", "three"),
        ];
        let recent = vec!["c".to_string(), "gone".to_string(), "a".to_string()];
        assert_eq!(rank("", &items, &recent), vec![2, 0, 1]);
    }

    #[test]
    fn better_match_beats_recent() {
        let items = [item("a", "x m a c", ""), item("b", "Mac", "mac")];
        assert_eq!(rank("mac", &items, &["a".to_string()]), vec![1, 0]);
    }

    #[test]
    fn case_is_ignored_and_no_match_is_dropped() {
        let items = [item("a", "Stop", "stop")];
        assert_eq!(rank("STO", &items, &[]), vec![0]);
        let accented = [item("a", "Écran", "")];
        assert_eq!(rank("ÉCR", &accented, &[]), vec![0]);
        assert_eq!(rank("écr", &accented, &[]), vec![0]);
        assert!(rank("zzz", &items, &[]).is_empty());
    }

    #[test]
    fn contiguous_beats_scattered() {
        let items = [item("a", "a-b-c", ""), item("b", "abc", "")];
        assert_eq!(rank("abc", &items, &[]), vec![1, 0]);
    }
}
