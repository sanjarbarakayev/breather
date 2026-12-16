use gpui_kit::{prelude::*, *};

use super::SelectRow;
use crate::module::Module;
use crate::{strings, theme};

/// A row's page; `back` is the overview key when this is not the overview itself.
pub(super) fn render(
    module: Option<&dyn Module>,
    row: Option<&str>,
    back: Option<&'static str>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let body = match (module, row) {
        (Some(module), Some(row)) => module.detail(row, window, cx),
        _ => div().into_any_element(),
    };
    let c = theme::colors(cx);
    let hover = c.sel;
    div()
        .id("shell-detail")
        .size_full()
        .overflow_y_scroll()
        // Clear of the window-drag strip along the top.
        .pt(px(20.0))
        .children(back.map(|key| {
            div().px(px(24.0)).pt(px(14.0)).flex().child(
                div()
                    .id("shell-back")
                    .test_support()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded_full()
                    .cursor_pointer()
                    .hover(move |d| d.bg(hover))
                    .on_click(move |_, window, cx| {
                        window.dispatch_action(Box::new(SelectRow(key.to_string())), cx)
                    })
                    .child(theme::text(
                        format!("\u{2039} {}", strings::OVERVIEW()),
                        c.text_muted,
                    )),
            )
        }))
        .child(body)
        .into_any_element()
}

pub(super) fn empty(cx: &App) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(crate::theme::colors(cx).text_muted)
        .child(crate::theme::text(
            crate::strings::NO_MODULES(),
            crate::theme::colors(cx).text_muted,
        ))
        .into_any_element()
}
