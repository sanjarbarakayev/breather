use gpui_kit::{component::Icon, prelude::*, *};

use super::Shell;
use crate::module::{FolderEntry, FolderIcon, Tone};
use crate::theme::{self, Colors};

pub(super) const WIDE_WIDTH: Pixels = px(200.0);
pub(super) const ICON_WIDTH: Pixels = px(56.0);

fn dot_color(tone: Tone, c: &Colors) -> Hsla {
    match tone {
        Tone::Good => c.good,
        Tone::Warn => c.warning,
        Tone::Danger => c.critical,
        Tone::Normal | Tone::Muted => c.text_muted,
    }
}

fn icon(folder: &FolderEntry, c: &Colors) -> AnyElement {
    match folder.icon {
        FolderIcon::Text(t) => theme::text(t, c.text).into_any_element(),
        FolderIcon::Svg(data) => Icon::default()
            .data(data)
            .size(px(20.0))
            .text_color(c.text)
            .into_any_element(),
    }
}

/// The status dot, ringed in the colour behind it so it reads against the glyph.
fn dot(tone: Tone, ring: Hsla, c: &Colors) -> Div {
    div()
        .absolute()
        .size(px(11.0))
        .rounded_full()
        .border_2()
        .border_color(ring)
        .bg(dot_color(tone, c))
}

/// A count that waits on the user is filled in the warning colour; a plain one stays quiet.
fn badge(n: u32, tone: Tone, c: &Colors) -> Div {
    let (bg, fg) = match tone {
        Tone::Warn => (c.warning, c.bg),
        _ => (c.axis, c.text_muted),
    };
    div()
        .min_w(px(18.0))
        .h(px(18.0))
        .px(px(5.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(bg)
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(theme::text(n.to_string(), fg))
}

fn entry(
    ix: usize,
    folder: &FolderEntry,
    selected: bool,
    rail: bool,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let c = theme::colors(cx);
    let back = if selected { c.sel } else { c.rail };
    let hover_bg = c.sel.opacity(0.5);
    let id = folder.id;
    let base = div()
        .id(SharedString::from(format!("folder-{id}")))
        .test_support()
        .relative()
        .flex()
        .items_center()
        .rounded(px(10.0))
        .cursor_pointer()
        .text_color(c.text)
        .when(selected, |d| d.bg(c.sel))
        .when(!selected, |d| d.hover(move |d| d.bg(hover_bg)))
        .on_click(cx.listener(move |shell, _, _, cx| shell.select_folder(ix, cx)));
    if rail {
        return base
            .size(px(40.0))
            .justify_center()
            .child(icon(folder, &c))
            .children(
                folder
                    .status
                    .map(|t| dot(t, back, &c).right(px(3.0)).bottom(px(3.0))),
            )
            .children(folder.badge.map(|n| {
                div().absolute().top(px(-4.0)).right(px(-6.0)).child(badge(
                    n,
                    folder.badge_tone,
                    &c,
                ))
            }))
            .into_any_element();
    }
    base.gap_2()
        .h(px(32.0))
        .px_2()
        .child(
            div().relative().child(icon(folder, &c)).children(
                folder
                    .status
                    .map(|t| dot(t, back, &c).right(px(-3.0)).bottom(px(-3.0))),
            ),
        )
        .child(div().flex_1().child(theme::text(folder.label, c.text)))
        .when_some(folder.badge, |d, n| {
            d.child(badge(n, folder.badge_tone, &c))
        })
        .into_any_element()
}

/// `rail`: icons only. A lone folder sits at the top; with several, pinned ones go last.
pub(super) fn render(
    folders: &[FolderEntry],
    selected: usize,
    rail: bool,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let c = theme::colors(cx);
    let (bg, border, muted) = (c.rail, c.line, c.text_muted);
    let pin = folders.len() > 1;
    let (top, bottom): (Vec<_>, Vec<_>) = folders
        .iter()
        .enumerate()
        .partition(|(_, f)| !(pin && f.pinned_bottom));

    div()
        .size_full()
        .flex()
        .flex_col()
        .when(rail, |d| d.items_center().pt_3())
        .p_2()
        .gap_1()
        .bg(bg)
        .border_r_1()
        .border_color(border)
        .children(
            top.into_iter()
                .map(|(ix, f)| entry(ix, f, ix == selected, rail, cx)),
        )
        .child(div().flex_1())
        .children(bottom.into_iter().map(|(ix, f)| {
            div()
                .flex()
                .flex_col()
                .child(entry(ix, f, ix == selected, rail, cx))
                .when(!rail, |d| {
                    d.when_some(f.footer.clone(), |d, text| {
                        d.child(
                            div()
                                .px_2()
                                .whitespace_nowrap()
                                .text_xs()
                                .text_color(muted)
                                .child(theme::text(text, muted)),
                        )
                    })
                })
        }))
        .into_any_element()
}
