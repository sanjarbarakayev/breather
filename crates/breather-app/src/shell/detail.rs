use gpui_kit::{prelude::*, *};

use crate::module::Module;

pub(super) fn render(
    module: Option<&dyn Module>,
    row: Option<&str>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let body = match (module, row) {
        (Some(module), Some(row)) => module.detail(row, window, cx),
        _ => div().into_any_element(),
    };
    div()
        .id("shell-detail")
        .size_full()
        .overflow_y_scroll()
        .bg(crate::theme::colors(cx).bg)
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
            crate::strings::NO_MODULES,
            crate::theme::colors(cx).text_muted,
        ))
        .into_any_element()
}
