use gpui_kit::{prelude::*, *};

use super::Shell;
use crate::module::{ListRow, Tone};
use crate::theme::{self, Colors};

pub(super) const WIDTH: Pixels = px(300.0);

fn tone_color(tone: Tone, c: &Colors) -> Hsla {
    match tone {
        Tone::Normal => c.text,
        Tone::Good => c.good,
        Tone::Warn => c.warning,
        Tone::Danger => c.critical,
        Tone::Muted => c.text_muted,
    }
}

fn section_header(title: &'static str, c: &Colors) -> impl IntoElement {
    div()
        .px(px(10.0))
        .pt(px(14.0))
        .pb_1()
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(theme::text(title, c.text_faint))
}

fn row(row: &ListRow, selected: bool, c: &Colors, cx: &mut Context<Shell>) -> AnyElement {
    let (sel, hover_bg) = (c.sel, c.sel.opacity(0.5));
    let key = row.key.clone();
    div()
        .id(SharedString::from(format!("row-{}", row.key)))
        .test_support()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .px(px(10.0))
        .py_2()
        .rounded_lg()
        .cursor_pointer()
        .when(selected, |d| d.bg(sel))
        .when(!selected, |d| d.hover(move |d| d.bg(hover_bg)))
        .on_click(cx.listener(move |shell, _, _, cx| shell.select_row(key.clone(), cx)))
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .child(theme::text(
                            row.title.clone(),
                            if row.muted { c.text_muted } else { c.text },
                        )),
                )
                // An empty subtitle would still take a line and make the row taller.
                .when(!row.subtitle.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(px(12.0))
                            .child(theme::text(row.subtitle.clone(), c.text_muted)),
                    )
                }),
        )
        .child(
            div()
                .text_size(px(12.0))
                .whitespace_nowrap()
                .child(theme::text(row.trailing.clone(), tone_color(row.tone, c))),
        )
        .into_any_element()
}

pub(super) fn render(
    rows: &[ListRow],
    selected: Option<&str>,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let c = theme::colors(cx);
    let (bg, border) = (c.pane, c.line);
    let mut items: Vec<AnyElement> = Vec::with_capacity(rows.len() + 4);
    let mut prev: Option<&'static str> = None;
    for r in rows {
        if r.section != prev {
            if let Some(title) = r.section {
                items.push(section_header(title, &c).into_any_element());
            }
            prev = r.section;
        }
        items.push(row(r, selected == Some(r.key.as_str()), &c, cx));
    }
    div()
        .id("shell-list")
        .size_full()
        .overflow_y_scroll()
        .p_2()
        .bg(bg)
        .border_r_1()
        .border_color(border)
        .children(items)
        .into_any_element()
}
