//! A folder's rows as grouped cards on its overview page, one line per row: the name, a
//! quiet detail, the state in its tone, and an optional action. A click dispatches
//! `SelectRow`, so any module page can place them.

use std::rc::Rc;

use gpui_kit::{prelude::*, *};

use super::SelectRow;
use crate::module::{ListRow, Tone};
use crate::theme::{self, Colors};

const CARD_MIN: Pixels = px(340.0);
const NAME_MIN: Pixels = px(110.0);
const ROW_GROUP: &str = "card-row";
/// How strongly a running row fills: a tint, so the text on it keeps its contrast.
const FILL_ALPHA: f32 = 0.12;

/// One row of a card, with the button that acts on it in place, if any.
pub struct CardRow {
    pub row: ListRow,
    pub action: Option<AnyElement>,
    /// A running job: the row fills as it goes, and hover swaps the trailing summary for
    /// `detail`.
    pub progress: Option<Progress>,
}

pub struct Progress {
    /// Share of the usual length done, 0 to 1.
    pub fraction: f32,
    /// Past the usual length: the fill turns to the warning colour.
    pub late: bool,
    pub detail: String,
}

/// A titled card; `wide` takes the full width instead of sharing a line.
pub struct Group {
    pub title: Option<&'static str>,
    pub rows: Vec<CardRow>,
    pub wide: bool,
    /// Row slots the card always takes, so a page does not shift as rows come and go;
    /// rows past the last slot fold into one "+N ta yana" line. 0 sizes to the rows.
    pub slots: usize,
    /// The line an empty card shows; without one an empty card is left out.
    pub empty: Option<&'static str>,
    /// Makes the "+N ta yana" line open the card in place.
    pub fold: Option<Fold>,
}

/// A card that opens in place: open, it lists every row and a line that folds it again.
pub struct Fold {
    pub id: &'static str,
    pub open: bool,
    pub toggle: Rc<dyn Fn(&mut App)>,
}

impl Group {
    pub fn new(title: Option<&'static str>, rows: Vec<CardRow>) -> Self {
        Self {
            title,
            rows,
            wide: false,
            slots: 0,
            empty: None,
            fold: None,
        }
    }

    pub fn wide(mut self) -> Self {
        self.wide = true;
        self
    }

    pub fn foldable(mut self, fold: Fold) -> Self {
        self.fold = Some(fold);
        self
    }

    /// Fixed `slots`, with `empty` shown when there is nothing.
    pub fn fixed(mut self, slots: usize, empty: &'static str) -> Self {
        self.slots = slots;
        self.empty = Some(empty);
        self
    }
}

const ROW_H: f32 = 46.0;

fn tone_color(tone: Tone, c: &Colors) -> Hsla {
    match tone {
        Tone::Normal => c.text,
        Tone::Good => c.good,
        Tone::Warn => c.warning,
        Tone::Danger => c.critical,
        Tone::Muted => c.text_muted,
    }
}

fn row(card_row: CardRow, first: bool, c: &Colors) -> AnyElement {
    let CardRow {
        row: r,
        action,
        progress,
    } = card_row;
    let key = r.key.clone();
    let hover = c.sel.opacity(0.6);
    // The hover sits inset with its own corners, so it never squares off the card's.
    let inner = div()
        .id(SharedString::from(format!("row-{}", r.key)))
        .test_support()
        .relative()
        .group(ROW_GROUP)
        // A running job fills its row as it goes, under everything else in it.
        .children(progress.as_ref().map(|p| {
            // The series colour: lime on dark, a deeper green on light, where lime would vanish.
            let tint = if p.late { c.warning } else { c.series[0] }.opacity(FILL_ALPHA);
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(relative(p.fraction.clamp(0.0, 1.0)))
                .rounded_l(px(11.0))
                .when(p.fraction >= 1.0, |d| d.rounded_r(px(11.0)))
                .bg(tint)
        }))
        .flex()
        .items_center()
        .gap(px(14.0))
        .px(px(14.0))
        .min_h(px(ROW_H - 6.0))
        .py(px(5.0))
        .rounded(px(11.0))
        .cursor_pointer()
        .hover(move |d| d.bg(hover))
        .on_click(move |_, window, cx| window.dispatch_action(Box::new(SelectRow(key.clone())), cx))
        .child(
            div()
                .min_w(NAME_MIN)
                .flex_none()
                .text_size(px(14.5))
                .font_weight(FontWeight::SEMIBOLD)
                .child(theme::text(
                    r.title.clone(),
                    if r.muted { c.text_muted } else { c.text },
                )),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .text_size(px(13.0))
                .truncate()
                // The hover's numbers may be wider than the summary; they take this room.
                .when(progress.is_some(), |d| {
                    d.group_hover(ROW_GROUP, |s| s.invisible())
                })
                .child(theme::text(r.subtitle.clone(), c.text_muted)),
        )
        .child({
            let summary = theme::text(
                r.trailing.clone(),
                match &progress {
                    Some(p) if p.late => c.warning,
                    _ => tone_color(r.tone, c),
                },
            );
            // With progress, hover swaps the summary for the exact numbers in the same place.
            match &progress {
                Some(p) => div()
                    .relative()
                    .text_size(px(13.5))
                    .whitespace_nowrap()
                    .child(
                        div()
                            .group_hover(ROW_GROUP, |s| s.invisible())
                            .child(summary),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .invisible()
                            .group_hover(ROW_GROUP, |s| s.visible())
                            .child(theme::text(p.detail.clone(), c.text)),
                    ),
                None => div().text_size(px(13.5)).whitespace_nowrap().child(summary),
            }
        })
        // The button acts on the row; its click must not also open the row's page.
        .children(action.map(|a| {
            div()
                .id("card-action")
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(a)
        }));
    div()
        .px(px(4.0))
        .py(px(3.0))
        .when(!first, |d| d.border_t_1().border_color(c.line))
        .child(inner)
        .into_any_element()
}

/// A quiet line inside a card: the empty card's text, or how many rows are folded.
fn note(text: SharedString, first: bool, c: &Colors) -> AnyElement {
    div()
        .flex()
        .items_center()
        .min_h(px(ROW_H))
        .px(px(18.0))
        .when(!first, |d| d.border_t_1().border_color(c.line))
        .text_size(px(13.5))
        .child(theme::text(text, c.text_muted))
        .into_any_element()
}

/// The fold line as a row: it opens or folds its card in place.
fn fold_line(text: SharedString, fold: &Fold, first: bool, c: &Colors) -> AnyElement {
    let toggle = fold.toggle.clone();
    let hover = c.sel.opacity(0.6);
    div()
        .px(px(4.0))
        .py(px(3.0))
        .when(!first, |d| d.border_t_1().border_color(c.line))
        .child(
            div()
                .id(fold.id)
                .test_support()
                .flex()
                .items_center()
                .min_h(px(ROW_H - 6.0))
                .px(px(14.0))
                .rounded(px(11.0))
                .cursor_pointer()
                .hover(move |d| d.bg(hover))
                .on_click(move |_, _, cx| toggle(cx))
                .text_size(px(13.5))
                .child(theme::text(text, c.text_muted)),
        )
        .into_any_element()
}

fn card(group: Group, c: &Colors) -> AnyElement {
    let Group {
        title,
        mut rows,
        wide,
        slots,
        empty,
        fold,
    } = group;
    let open = fold.as_ref().is_some_and(|f| f.open) && slots > 0 && rows.len() > slots;
    let folded = (!open && slots > 0 && rows.len() > slots).then(|| {
        let hidden = rows.len() - (slots - 1);
        rows.truncate(slots - 1);
        crate::strings::fill(crate::strings::MORE_ITEMS(), "n", hidden)
    });
    let fold_text = match (&folded, open) {
        (Some(t), _) => Some(t.clone()),
        (None, true) => Some(crate::strings::SHOW_LESS().to_string()),
        (None, false) => None,
    };
    let is_empty = rows.is_empty() && folded.is_none();
    let mut d = div().min_w(CARD_MIN).flex().flex_col().gap(px(8.0));
    d.style().flex_grow = Some(1.0);
    d.style().flex_basis = Some(relative(if wide { 1.0 } else { 0.4 }).into());
    let count = rows.len();
    d.children(title.map(|t| {
        div()
            .px(px(6.0))
            .text_size(px(13.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child(theme::text(t, c.text_muted))
    }))
    .child(
        div()
            .rounded(px(16.0))
            .overflow_hidden()
            // An empty card keeps only its outline over the window, so the eye goes to the
            // cards with rows; a glass fill would read lighter than a card on dark.
            .when(!is_empty, |d| d.bg(c.card))
            .border_1()
            .border_color(c.glass_line)
            .when(slots > 0, |d| d.min_h(px(ROW_H * slots as f32 + 2.0)))
            .children(rows.into_iter().enumerate().map(|(i, r)| row(r, i == 0, c)))
            .children(fold_text.map(|t| match &fold {
                Some(f) => fold_line(t.into(), f, count == 0, c),
                None => note(t.into(), count == 0, c),
            }))
            .children(empty.filter(|_| is_empty).map(|t| note(t.into(), true, c))),
    )
    .into_any_element()
}

/// The groups as cards, two to a line unless wide; nothing when every group is empty.
pub fn groups(groups: Vec<Group>, cx: &App) -> Option<AnyElement> {
    let c = theme::colors(cx);
    let groups: Vec<Group> = groups
        .into_iter()
        .filter(|g| !g.rows.is_empty() || g.empty.is_some())
        .collect();
    if groups.is_empty() {
        return None;
    }
    Some(
        div()
            .flex()
            .flex_wrap()
            .gap(px(14.0))
            .children(groups.into_iter().map(|g| card(g, &c)))
            .into_any_element(),
    )
}

/// `rows` grouped by section in their order, without actions; `skip` drops the overview
/// row itself.
pub fn render(rows: &[ListRow], skip: Option<&str>, cx: &App) -> Option<AnyElement> {
    let mut out: Vec<Group> = Vec::new();
    for r in rows.iter().filter(|r| Some(r.key.as_str()) != skip) {
        let card_row = CardRow {
            row: r.clone(),
            action: None,
            progress: None,
        };
        match out.last_mut() {
            Some(g) if g.title == r.section => g.rows.push(card_row),
            _ => out.push(Group::new(r.section, vec![card_row])),
        }
    }
    groups(out, cx)
}
