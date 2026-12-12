//! The command palette: ranks items by a fuzzy match on label and alias, and shows them as an overlay.

use gpui_kit::{
    component::input::{Input, InputEvent, InputState},
    prelude::*,
    *,
};

use crate::shell::Shell;
use crate::strings;

const CONTEXT: &str = "BreatherPalette";
const WIDTH: Pixels = px(560.0);
const TOP: Pixels = px(80.0);
/// Rows shown before the list scrolls.
const VISIBLE: usize = 10;
const ROW_HEIGHT: f32 = 34.0;
const BACKDROP_ALPHA: f32 = 0.6;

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
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(strings::PALETTE_HINT));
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
        let (panel, border, active, muted) = (c.pane, c.line, c.sel, c.text_muted);
        let rows = self
            .ranked
            .iter()
            .enumerate()
            .map(|(at, &i)| {
                let label = self.entries[i].item.label.clone();
                div()
                    .id(SharedString::from(format!("palette-item-{at}")))
                    .test_support()
                    .h(px(ROW_HEIGHT))
                    .flex()
                    .items_center()
                    .px_3()
                    .rounded_md()
                    .cursor_pointer()
                    .when(at == self.selected, |d| d.bg(active))
                    .on_click(cx.listener(move |this, _, window, cx| this.run(at, window, cx)))
                    .child(crate::theme::text(label, c.text))
            })
            .collect::<Vec<_>>();
        let empty = rows.is_empty().then(|| {
            div()
                .px_3()
                .py_2()
                .child(crate::theme::text(strings::PALETTE_EMPTY, muted))
        });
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
                    .gap_1()
                    .p_2()
                    .bg(panel)
                    .border_1()
                    .border_color(border)
                    .rounded_lg()
                    .shadow_lg()
                    .on_action(cx.listener(|this, _: &NextItem, _, cx| this.step(1, cx)))
                    .on_action(cx.listener(|this, _: &PrevItem, _, cx| this.step(-1, cx)))
                    .child(
                        div()
                            .px_1()
                            .mb_1()
                            .rounded_md()
                            .bg(c.bg)
                            .border_1()
                            .border_color(border)
                            .child(
                                Input::new(&self.input)
                                    .id("palette-input")
                                    .appearance(false)
                                    .text_color(c.text),
                            ),
                    )
                    .child(
                        div()
                            .id("palette-list")
                            .flex()
                            .flex_col()
                            .max_h(px(ROW_HEIGHT * VISIBLE as f32))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .children(rows)
                            .children(empty),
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
