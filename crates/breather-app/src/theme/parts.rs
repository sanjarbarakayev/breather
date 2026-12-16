//! Small themed pieces: capsule buttons and the rounded numeral.

use gpui_kit::{prelude::*, *};

use super::{colors, text};

/// Fill behind a quiet button's text: the text colour at low alpha.
const QUIET_FILL: f32 = 0.14;
const QUIET_HOVER: f32 = 0.22;
/// The system's rounded SF face; a missing face falls back to the default font.
const ROUNDED: &str = ".SF NS Rounded";

fn capsule(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(14.0))
        .py(px(6.0))
        .rounded_full()
        .cursor_pointer()
        .font_weight(FontWeight::MEDIUM)
}

/// A quiet capsule: `fg` text on a low-alpha wash of the same colour, a little stronger on
/// hover. `fg` decides the meaning (critical for Stop, the accent for Allow).
pub fn quiet_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    fg: Hsla,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let hover = fg.opacity(QUIET_HOVER);
    capsule(id)
        .test_support()
        .bg(fg.opacity(QUIET_FILL))
        .hover(move |d| d.bg(hover))
        .on_click(on_click)
        .child(text(label, fg))
        .into_any_element()
}

/// The page's main action: accent fill, `on_accent` text.
pub fn primary_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let c = colors(cx);
    let hover = c.accent.opacity(0.88);
    capsule(id)
        .test_support()
        .bg(c.accent)
        .hover(move |d| d.bg(hover))
        .on_click(on_click)
        .child(text(label, c.on_accent))
        .into_any_element()
}

/// A large figure in the rounded face, falling back to the default font when the system
/// lacks it.
pub fn numeral(value: impl Into<SharedString>, size: Pixels, color: Hsla, cx: &App) -> Div {
    let ts = cx.text_system();
    let rounded = ts
        .get_font_for_id(ts.resolve_font(&font(ROUNDED)))
        .is_some_and(|f| f.family.as_ref() == ROUNDED);
    div()
        .when(rounded, |d| d.font_family(ROUNDED))
        .text_size(size)
        .font_weight(FontWeight::MEDIUM)
        // A label keeps its own short line box, so the height is set here or a large
        // figure runs into the lines around it.
        .h(size * 1.1)
        .flex()
        .items_center()
        .child(text(value, color))
}

/// A detail page's facts as one card, one row per fact, like the overview's cards.
pub fn facts_card(rows: Vec<AnyElement>, cx: &App) -> AnyElement {
    let c = colors(cx);
    div()
        .rounded(px(16.0))
        .overflow_hidden()
        .bg(c.card)
        .border_1()
        .border_color(c.glass_line)
        .children(rows.into_iter().enumerate().map(|(i, r)| {
            div()
                .flex()
                .items_center()
                .min_h(px(42.0))
                .px(px(18.0))
                .py(px(4.0))
                .when(i > 0, |d| d.border_t_1().border_color(c.line))
                .child(r)
        }))
        .into_any_element()
}
